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
import GlobalRunnerHeartbeatsUtil, {
  GlobalRunnerHeartbeat,
  GlobalRunnerHeartbeats,
} from "../Runner/GlobalRunnerHeartbeats";
import GlobalProbesDisconnectedUtil, {
  DisconnectedGlobalProbe,
  GlobalProbesDisconnected,
} from "../Probe/GlobalProbesDisconnected";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeFleetProbeDiagnostics,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
  readProbeConfigEnvPrefix,
} from "../Probe/ProbeReplicaDiagnostics";
import { ProbeDisagreement } from "../Probe/ProbeDisagreement";
import ProbeEgressUtil, {
  PROBE_EGRESS_LOST_NOT_HOLDING_WORDS,
  PROBE_EGRESS_UNKNOWN_ERROR,
  ProbeEgress,
  ProbeEgressLoss,
} from "../Probe/ProbeEgress";
import ProbeClockSkewUtil, {
  PROBE_CLOCK_SKEW_AHEAD_WORDS,
  ProbeClockSkewVerdict,
} from "../Probe/ProbeClockSkew";
import ReceivingHistoryUtil, {
  NOT_RECEIVING_TIMES,
  NOT_RECEIVING_WORDS,
  NotReceivingVerdict,
  RECEIVING_HISTORY_GUIDE,
  ReceivingHistory,
  TELEMETRY_LOST_QUEUES_WORDS,
  TELEMETRY_LOST_WORDS,
  TelemetryLostVerdict,
} from "./ReceivingHistory";
import {
  TelemetryIngestLossReason,
  describeLostQueueJobs,
} from "../Telemetry/TelemetryIngestLossReason";
import TelemetryRefusalsUtil, {
  TELEMETRY_REFUSED_BATCHES,
  TELEMETRY_REFUSED_LIMIT,
  TELEMETRY_REFUSED_MORE_PROJECTS,
  TELEMETRY_REFUSED_PROJECTS_PATH,
  TelemetryRefusedAllVerdict,
  TelemetryRefusedBufferVerdict,
  VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS,
  getTelemetryRefusedProjectPath,
} from "./TelemetryRefusals";
import {
  TelemetryIngestRefusals,
  TelemetryIngestRefusedProject,
  TelemetryIngestWalRefusedProject,
} from "../Telemetry/TelemetryIngestRefusals";
import ClockSkewUtil, {
  CLOCK_SKEW_BEHIND_WORDS,
  CLOCK_SKEW_SECONDS,
  CLOCK_SOURCE_NAMES,
  ClockReading,
  ClockSkewAmount,
  ClockSkewVerdict,
} from "./ClockSkew";
import { ServerSendingState } from "../ServerSending/ServerSendingStatus";
import TwilioCallbacksUtil, {
  InstallationHealthTwilioCallbacks,
  TWILIO_CALLBACKS_NOT_REACHING_WORDS,
  TWILIO_CALLBACKS_REFUSED_WORDS,
  TwilioCallbackKey,
  TwilioCallbacksUnanswered,
} from "./TwilioCallbacks";
import CustomChannelHealthUtil, {
  CustomChannelHealthFact,
} from "../CustomNotificationChannel/CustomChannelHealth";
import NotificationDeliveryLedgerUtil, {
  NotificationDeliveryFacts,
} from "../NotificationDelivery/NotificationDeliveryLedger";
import EmailReputation, {
  EmailReputationCounts,
} from "../Email/EmailReputation";
import QueueWorkersHealthUtil, {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX_ON,
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS,
  INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
  INSTALLATION_HEALTH_SCHEDULED_JOBS,
  InstallationHealthOwnChecks,
  InstallationHealthQueue,
  InstallationHealthQueueWorkers,
  QueueWorkersVerdict,
} from "./QueueWorkersHealth";
import QueueJobFailuresHealthUtil, {
  INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS,
  QueueJobFailureFindingWords,
} from "./QueueJobFailuresHealth";
import QueueFailedJobsHealthUtil, {
  INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES,
} from "./QueueFailedJobsHealth";
import ScheduledJobsHealthUtil, {
  INSTALLATION_HEALTH_SCHEDULED_JOB_FAILING_WORDS,
  INSTALLATION_HEALTH_SCHEDULED_JOB_NOT_RUNNING_WORDS,
  INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS,
  InstallationHealthScheduledJobs,
  ScheduledJobFindingWords,
} from "./ScheduledJobsHealth";
import SelfHeartbeatHealthUtil, {
  INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
  InstallationHealthSelfHeartbeat,
  SelfHeartbeatAttempt,
} from "./SelfHeartbeatHealth";
import HostChecksUtil, {
  HOST_CHECKS_TITLES,
  HostCheckFindingSay,
  HostChecksFact,
  HostChecksSource,
  InstallationHealthHostChecksLine,
} from "./HostChecks";
import UpgradeHealthUtil, {
  INSTALLATION_HEALTH_UPGRADE_STUCK_FIX,
  InstallationHealthUpgrade,
  UpgradeHealthSentence,
} from "./UpgradeHealth";
import MigrationStepsHealthUtil, {
  ClickhouseSchemaSentence,
  InstallationHealthClickhouseSchema,
  InstallationHealthStartupMigrationFailure,
} from "./MigrationStepsHealth";
import ProcessHealthUtil, {
  PROCESS_EVENT_LOOP_BLOCKED_FIX,
  PROCESS_EVENT_LOOP_BLOCKED_WORDS,
  PROCESS_HEAP_PRESSURE_WORDS,
  PROCESS_MEMORY_FIX,
  PROCESS_MIXED_VERSIONS_FIXES,
  PROCESS_MIXED_VERSIONS_WORDS,
  PROCESS_RESTARTING_FIX,
  PROCESS_RESTARTING_WORDS,
  PROCESS_ROLE_MISSING_FIX,
  PROCESS_ROLE_MISSING_FIX_ON,
  PROCESS_ROLE_MISSING_WORDS,
  PROCESS_SETTINGS_DIFFER_FIXES,
  PROCESS_SETTINGS_DIFFER_WORDS,
  ProcessConfig,
  ProcessFindingKind,
  ProcessFindingSpec,
  ProcessFleet,
  ProcessRunning,
  ProcessView,
} from "./ProcessHealth";
import ComponentVersionsUtil, {
  GLOBAL_PROBE_RELEASE_FIXES,
  GLOBAL_PROBE_RELEASE_WORDS,
  GlobalProbeReleaseRead,
  GlobalProbeReleaseSpec,
  GlobalProbeReplicaRead,
} from "./ComponentVersions";
import {
  InstallationHealthChartFinding,
  judgeChartFindings,
} from "./ChartFindings";
import {
  INSTALLATION_HEALTH_MASTER_ADMINS,
  MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS,
} from "../ServerSetup/MasterAdminTwoFactor";
import {
  INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS,
  INSTALLATION_HEALTH_MIGRATIONS,
  InstallationHealthMigrationsAhead,
} from "./DatabaseAheadHealth";
import ServerSetupChecklistUtil, {
  ServerInstallKind,
  ServerSetupCheckDefinition,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupCheckTier,
  ServerSetupChecklistAnswer,
  ServerSetupStatus,
  SERVER_SETUP_ADMIN_PATHS,
  SERVER_SETUP_GUIDES,
} from "../ServerSetup/ServerSetupChecklist";
import { CertificateOrderFailureCause } from "../CustomDomain/CertificateOrderFailureCause";
import {
  ServedCertificateFact,
  ServedCertificateState,
} from "./ServedCertificate";
import TrustedCaCertificatesHealthUtil, {
  INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS,
  INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS,
  InstallationHealthTrustedCaCertificates,
  TrustedCaCertificateNotice,
  TrustedCaCertificateNoticeKind,
} from "./TrustedCaCertificatesHealth";
import WorkspaceAppHealthUtil, {
  WORKSPACE_APP_PROBLEM_WORDS,
  WORKSPACE_APPS_TITLE,
  WorkspaceAppFinding,
  WorkspaceAppProblem,
} from "../Workspace/WorkspaceAppHealth";
import {
  ClickhouseDistributionQueueState,
  ClickhouseInsertRefusal,
  ClickhouseInsertRefusalCode,
  ClickhouseInsertRefusalGroup,
  ClickhouseKeeperState,
  ClickhouseReplicasState,
  formatClickhouseTableList,
  groupClickhouseInsertRefusals,
  isClickhouseKeeperUnreachable,
} from "../AnalyticsDatabase/ClickhouseReplicationHealth";
import {
  ClickhouseRetentionBacklog,
  formatClickhouseRetentionTables,
  getClickhouseRetentionCommands,
} from "../AnalyticsDatabase/ClickhouseRetention";
import {
  CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS,
  CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS,
  InstanceCapacityForecast,
} from "../InstanceCapacity/InstanceCapacityForecast";
import {
  InstallKindWords,
  getInstallKindWords,
  readServerInstallKind,
} from "./InstallKindWords";
import {
  CHART_FINDINGS_GUIDE,
  ENCRYPTION_SECRET_ROTATION_GUIDE,
  LIVE_UPDATES_GUIDE_ON_KUBERNETES,
  ONEUPTIME_HEALTH_GUIDES,
  VISITOR_ADDRESSES_GUIDE_ON_DOCKER_COMPOSE,
} from "./InstallationHealthGuides";
import {
  InstallationHealthMigrateJob,
  MigrationFixOn,
  getMigrationFixOn,
} from "./MigrateJob";
import {
  ProbeFixWords,
  ProbeHelmDeploymentRunning,
  getDevicePollFixOnDeployment,
  getInvertedBatchingFixOnDeployment,
  getProbeFixOnDeployment,
  isQuickstartProbeSetting,
} from "./ProbeFixOnDeployment";
import { getProbeReplicaDegradedFindings } from "./ProbeReplicaDegraded";
import {
  INSTALLATION_HEALTH_QUEUE_WAITED_WORDS,
  INSTALLATION_HEALTH_TELEMETRY_QUEUE_LOSING_WORDS,
  QueueBehind,
  QueueWaitReading,
  getQueueBacklogFix,
  getQueuesBehind,
  getQueuesWaitRead,
} from "./QueueBacklog";
import { QueueJobsRunBy } from "../InstanceCapacity/QueueWait";
import {
  POSTGRES_CONNECTIONS_FIX_PERCENT,
  POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
  QUEUE_BACKLOG_COUNT_LIMIT,
  TELEMETRY_BODY_LIFETIME_SECONDS,
  VALKEY_MEMORY_FIX_PERCENT,
  VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
  isValkeyMemoryAtFixLine,
  isValkeyRefusingTelemetry,
} from "../InstanceHealth/HealthThresholds";
import {
  INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS,
  INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT,
  INSTALLATION_HEALTH_VALKEY_RESTARTED,
} from "./ValkeyFindings";
import ValkeyCountersUtil, {
  ValkeyCounterWindow,
  ValkeyRecentCount,
} from "../InstanceHealth/ValkeyCounters";
import ValkeyRestartUtil, { ValkeyRestart } from "./ValkeyRestart";
import { InstallationHealthAddressMismatch } from "./OpenedAddress";
import DatastoreErrorsUtil, {
  INSTALLATION_HEALTH_POSTGRES_POOL_FIX,
  InstallationHealthDatastoreErrorKind,
  InstallationHealthDatastoreErrorVerdict,
  InstallationHealthPingedDatastore,
  InstallationHealthPostgresPool,
  isPostgresPoolExhausted,
} from "./DatastoreErrors";
import PostgresFindingsUtil, {
  INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
  InstallationHealthPostgresBloatedTable,
  InstallationHealthPostgresLockWaits,
  InstallationHealthPostgresVacuumHolders,
  POSTGRES_LOCK_WAITS_FIX_COUNT,
  PostgresFindingVerdict,
  PostgresWraparoundVerdict,
} from "./PostgresFindings";
import PostgresDiskUtil, {
  INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX,
  INSTALLATION_HEALTH_POSTGRES_DISK_WORDS,
  INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX,
  INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_WORDS,
  InstallationHealthPostgresDisk,
  InstallationHealthPostgresDiskFullWrite,
  InstallationHealthPostgresIdleSlot,
  PostgresDiskVerdict,
} from "./PostgresDisk";
import { INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX } from "../InstanceCapacity/PgBouncerPools";
import RealtimeConnectionErrorsUtil, {
  REALTIME_PATH,
  RealtimeConnectionErrorCounts,
  RealtimeConnectionErrorKind,
} from "../Realtime/RealtimeConnectionErrors";
import RealtimeTransportsUtil, {
  RealtimeTransportCounts,
} from "../Realtime/RealtimeTransports";
import { AddressCheckResult } from "./AddressCheck";
import { PROXY_FIXES, ProxyFixKind, getProxyFix } from "./ProxyFixes";
import NetworkCheckUtil, {
  NetworkCheckHostResult,
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
} from "./NetworkCheck";
import InstallationHealthSetupReason from "./InstallationHealthSetupReason";
import {
  InstallationHealthAction,
  parseInstallationHealthAction,
} from "./InstallationHealthActions";
import UpdateAvailableHealthUtil, {
  INSTALLATION_HEALTH_BREAKING_CHANGES,
  INSTALLATION_HEALTH_UPDATE_WORDS,
  InstallationHealthUpdate,
  UpdateAvailableReason,
} from "./UpdateAvailableHealth";
import DatastoreVersionHealthUtil, {
  DATASTORE_VERSIONS_GUIDE,
  DATASTORE_VERSION_TITLE,
  DATASTORE_VERSION_WORDS,
  DatastoreVersionReading,
  DatastoreVersionVerdict,
  InstallationHealthDatastoreVersions,
} from "./DatastoreVersionHealth";
import { Datastore } from "../Datastore/SupportedVersions";
import ColumnLength from "../Database/ColumnLength";

/*
 * WHAT IS WRONG WITH THIS INSTALLATION, AND THE FIX FOR EACH (#6826).
 *
 * One list of findings, worst first, each with what is wrong, why it matters
 * and the exact fix. The server works it out from what it can see of itself
 * (/api/admin/health/doctor, App/API/AdminHealth.ts):
 *
 *   - PostgreSQL, ClickHouse and Valkey answer;
 *   - each runs a version OneUptime runs on, short of its end of life
 *     (#12893, DatastoreVersionHealth);
 *   - the database migrations have all run, and none failed;
 *   - ClickHouse's disks have room;
 *   - the background queues are moving: a server takes jobs from each, its
 *     scheduled jobs are on time, and OneUptime's own checks - master
 *     admins' alerts, the capacity emails - ran lately (#12927,
 *     QueueWorkersHealth);
 *   - each scheduled job runs, and its runs do not keep failing or being
 *     skipped (#12929, ScheduledJobsHealth);
 *   - no queue's jobs keep failing: ten failures in the last 15 minutes,
 *     counted by job name (#12932, QueueJobFailuresHealth);
 *   - the heartbeat someone outside watches, where one is set up, reached
 *     its URL (#12784, SelfHeartbeatHealth);
 *   - what the scheduled doctor last saw from the host or the cluster, and
 *     whether its reports stopped (#12820, HostChecks);
 *   - the server's processes stay up: none keeps restarting, runs its heap
 *     to its limit or blocks its event loop, and no role is gone without
 *     being stopped (#12763, ProcessHealth);
 *   - and they agree: none runs another version, or another value of a
 *     setting they must share, for long (#12772, ProcessHealth), and every
 *     global probe runs the server's release (ComponentVersions);
 *   - no telemetry OneUptime accepted was lost, and it was receiving, in
 *     the last day (#12761, ReceivingHistory);
 *   - it refuses no telemetry now for the telemetry queue's sake: neither
 *     every project's nor one project's flood (#12764, TelemetryRefusals);
 *   - the clock of the app that checked agrees with each datastore's it
 *     reaches (#12781, ClockSkew);
 *   - the global probes keep up: none is behind, its monitors checked or
 *     its network devices polled later than their interval (#9488, #9499,
 *     Types/Probe/ProbeBehind), with how far behind (#11543) - and, for one
 *     behind on its devices, what to set to keep up (#11880);
 *   - the global probes report: none stopped while another still reports,
 *     leaving monitors checked by no other probe, or from fewer probes
 *     than set (#12953, Types/Probe/GlobalProbesDisconnected);
 *   - the App replicas hand the probes their work: none answers most probe
 *     requests for it busy (#11323, Types/Probe/ProbeWorkRefusals). While
 *     one does, a probe that is behind is not told to be resized;
 *   - the global Runners heartbeat: none has been silent for the alive
 *     window (#12963, Types/Runner/GlobalRunnerHeartbeats);
 *   - the version, against the latest release;
 *   - the server setup checklist (#6824): email, HTTPS, sign-ups, SMS and
 *     calls, probes, backups, update checks. Its words are reused here, so
 *     the checklist and this list never say a thing two ways;
 *   - the Slack and Microsoft Teams apps the server runs with (#12944,
 *     Types/Workspace/WorkspaceAppHealth): each problem, with its fix.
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
 *   - info: worth knowing, nothing to do yet: a newer release with nothing
 *     to read before taking it (#12885, UpdateAvailableHealth). Listed
 *     last, never counted, and the overall status stays all right.
 *
 * Pure, with no Node or browser APIs.
 */

export enum InstallationHealthLevel {
  Fix = "fix",
  Warn = "warn",
  // Worth knowing, nothing to fix (#12885): a reader from before it skips it.
  Info = "info",
}

export enum InstallationHealthFindingId {
  Postgres = "postgres",
  Clickhouse = "clickhouse",
  Valkey = "valkey",
  QueueValkey = "queue-valkey",
  /*
   * A datastore's version against those OneUptime runs on (#12893,
   * DatastoreVersionHealth): its finding's id is this and the datastore's
   * ("datastore-version-end-of-life-postgresql"), one finding a datastore.
   */
  DatastoreVersionUnsupported = "datastore-version-unsupported",
  DatastoreVersionEndOfLife = "datastore-version-end-of-life",
  DatastoreVersionUntested = "datastore-version-untested",
  ValkeyEvictionPolicy = "valkey-eviction-policy",
  ValkeyMemory = "valkey-memory",
  ValkeyEvictions = "valkey-evictions",
  ValkeyRejectedConnections = "valkey-rejected-connections",
  ValkeyPersistenceFailed = "valkey-persistence-failed",
  // The Valkey that holds the queues restarted in the last day (#12773).
  ValkeyRestarted = "valkey-restarted",
  PostgresConnections = "postgres-connections",
  PostgresBlockedQueries = "postgres-blocked-queries",
  // A transaction held open, and a table vacuum has not cleaned (#12771).
  PostgresLongTransaction = "postgres-long-transaction",
  PostgresTableBloat = "postgres-table-bloat",
  // OneUptime's pool full as the check began and as it ended (#12767).
  PostgresPoolExhausted = "postgres-pool-exhausted",
  PostgresWraparound = "postgres-wraparound",
  // PostgreSQL's disk, and a slot nothing uses keeping WAL on it (#12766).
  PostgresDisk = "postgres-disk",
  PostgresSlotRetainingWal = "postgres-slot-retaining-wal",
  PostgresReadReplica = "postgres-read-replica",
  PostgresStartupParamsStripped = "postgres-startup-params-stripped",
  ClickhouseInsertBackpressure = "clickhouse-insert-backpressure",
  ClickhouseFailedMutations = "clickhouse-failed-mutations",
  ClickhouseTooManyParts = "clickhouse-too-many-parts",
  // Read-only tables, Keeper and the distributed insert queue (#12765).
  ClickhouseReplicasReadOnly = "clickhouse-replicas-read-only",
  ClickhouseKeeperUnreachable = "clickhouse-keeper-unreachable",
  ClickhouseDistributionQueue = "clickhouse-distribution-queue",
  /*
   * Inserts ClickHouse refused for a reason no retry gets past (#12765):
   * its finding's id is this and the refusal's code
   * ("clickhouse-inserts-refused-242"), one finding a reason.
   */
  ClickhouseInsertsRefused = "clickhouse-inserts-refused",
  // Telemetry ClickHouse keeps past its retention (#12779).
  RetentionNotApplied = "retention-not-applied",
  MigrationFailed = "migration-failed",
  MigrationsPending = "migrations-pending",
  /*
   * An upgrade to a newer release than this server runs that stopped
   * (#12883): a migration of it failed, and this release serves meanwhile.
   */
  UpgradeStuck = "upgrade-stuck",
  /*
   * An upgrade to a newer release whose migrations are being applied
   * (#12883): which one, its place, and how long it has run.
   */
  UpgradeInProgress = "upgrade-in-progress",
  /*
   * What the latest ClickHouse schema sync could not do (#12891): a column
   * whose type differs from the model, a view it left out or could not
   * create.
   */
  ClickhouseSchemaDrift = "clickhouse-schema-drift",
  /*
   * A startup migration that failed and has not run since (#12891): what it
   * applies from the environment did not apply.
   */
  StartupMigrationFailed = "startup-migration-failed",
  // Migrations a newer OneUptime applied, after a rollback (#12775).
  DatabaseNewerThanApp = "database-newer-than-app",
  ClickhouseDisk = "clickhouse-disk",
  // A ClickHouse disk forecast to fill within two weeks (#12799).
  ClickhouseDiskForecast = "clickhouse-disk-forecast",
  QueueBacklog = "queue-backlog",
  /*
   * Jobs the release before an update kept in Valkey, which no server has
   * read since (#16933): said for three days after the update.
   */
  EarlierReleaseJobsNotRead = "earlier-release-jobs-not-read",
  // A queue whose jobs keep failing: ten failures or more in the last 15 minutes (#12932).
  BackgroundJobsFailing = "background-jobs-failing",
  /*
   * Audit log entries ClickHouse did not store (#12933): the failed jobs
   * the audit log's queue keeps until a master admin retries them.
   */
  AuditLogEntriesNotStored = "audit-log-entries-not-stored",
  /*
   * Queues no server takes jobs from (#12927): one finding naming them,
   * something to fix when paging or notifications stop.
   */
  NoQueueWorkers = "no-queue-workers",
  // Scheduled jobs overdue in a queue a server may still be connected to (#12927).
  ScheduledJobsOverdue = "scheduled-jobs-overdue",
  // Scheduled jobs that have not started for three of their intervals (#12929).
  ScheduledJobNotRunning = "scheduled-job-not-running",
  // Scheduled jobs whose last runs failed in a row (#12929).
  ScheduledJobFailing = "scheduled-job-failing",
  // Scheduled jobs whose last runs were skipped in a row, their previous run still going (#12929).
  ScheduledJobSkipped = "scheduled-job-skipped",
  // OneUptime's own checks - master admins' alerts, capacity emails - have not run lately (#12927).
  OwnChecksNotRunning = "own-checks-not-running",
  // The heartbeat URL did not take the last heartbeat (#12784).
  SelfHeartbeatNotTaken = "self-heartbeat-not-taken",
  /*
   * What the scheduled doctor saw from the host (npm run doctor on Docker
   * Compose) and from the cluster (the Helm chart's doctor CronJob), and
   * that its reports stopped (#12820, HostChecks). A kind it reported is
   * this and the doctor's own id ("host-check-container-restarting").
   */
  HostCheck = "host-check",
  ClusterCheck = "cluster-check",
  HostChecksOverdue = "host-checks-overdue",
  ClusterChecksOverdue = "cluster-checks-overdue",
  /*
   * The server's own processes (#12763, ProcessHealth): one that keeps
   * restarting, a heap near its limit, an event loop blocked, a role no
   * process reports any more. Each finding's id is this and the role and
   * host ("process-restarting-worker-<pod>"), one a host.
   */
  ProcessRestarting = "process-restarting",
  ProcessHeapPressure = "process-heap-pressure",
  ProcessEventLoopBlocked = "process-event-loop-blocked",
  ProcessRoleMissing = "process-role-missing",
  /*
   * Server processes on different versions, or with different values of a
   * setting they must share, side by side for ten minutes (#12772): one
   * finding each, naming the roles and hosts.
   */
  ProcessMixedVersions = "process-mixed-versions",
  ProcessSettingsDiffer = "process-settings-differ",
  /*
   * Telemetry OneUptime accepted and then lost in the last day (#12761):
   * "telemetry-lost-<reason>" (TelemetryIngestLossReason), one finding a
   * reason; "telemetry-lost" for a loss recorded before the reasons were.
   */
  TelemetryLost = "telemetry-lost",
  // A time OneUptime was not receiving in the last day, or one going on (#12761).
  NotReceiving = "not-receiving",
  // The record of both could not be read, so neither was checked.
  ReceivingUnchecked = "receiving-unchecked",
  /*
   * Telemetry OneUptime refuses now for the telemetry queue's sake (#12764,
   * TelemetryRefusals): every project's while the Valkey that holds the
   * queue is too full; one project's signal while too much of it waits -
   * "telemetry-refused-project-<project id>-<signal>", one finding a
   * refused signal - and how many more projects are refused than are named.
   */
  TelemetryRefusedAll = "telemetry-refused-all",
  TelemetryRefusedProject = "telemetry-refused-project",
  TelemetryRefusedMoreProjects = "telemetry-refused-more-projects",
  // What the processes that take telemetry refuse could not be read.
  TelemetryRefusedUnchecked = "telemetry-refused-unchecked",
  /*
   * Telemetry this release refuses for a reason the Node release never had
   * (#15526): every project's on the processes whose telemetry buffer on
   * disk is nearly full; a project holding most of a half-full buffer -
   * "telemetry-refused-buffer-project-<project id>", one finding a project -
   * and how many more are refused than are named.
   */
  TelemetryRefusedBuffer = "telemetry-refused-buffer",
  TelemetryRefusedBufferProject = "telemetry-refused-buffer-project",
  TelemetryRefusedBufferMoreProjects = "telemetry-refused-buffer-more-projects",
  /*
   * The clock of the app that checked and a datastore's, apart by more than
   * CLOCK_SKEW_WARN_MS (#12781, ClockSkew): the pair furthest apart.
   */
  ClockSkew = "clock-skew",
  // No datastore's clock could be read, so none was compared.
  ClockSkewUnchecked = "clock-skew-unchecked",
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
   * A global probe that stopped reporting while another still reports
   * (#12953, GlobalProbesDisconnected): "global-probe-disconnected-<id>",
   * one finding a probe.
   */
  GlobalProbeDisconnected = "global-probe-disconnected",
  /*
   * A global Runner that has not heartbeated for the alive window (#12963):
   * "global-runner-silent-<id>", one finding a Runner.
   */
  GlobalRunnerSilent = "global-runner-silent",
  /*
   * A connected global probe a minor release or more from the server's, or
   * whose replicas run different releases (#12772, ComponentVersions):
   * "global-probe-release-<id>", one finding a probe.
   */
  GlobalProbeRelease = "global-probe-release",
  /*
   * App replicas that answer most of the probes' requests for work busy
   * (#11323): one finding, naming them.
   */
  ProbeWorkRefused = "probe-work-refused",
  ProbeInvertedBatching = "probe-inverted-batching",
  ProbeIcmpUnavailable = "probe-icmp-unavailable",
  ProbePlaywrightUnavailable = "probe-playwright-unavailable",
  ProbeReplicaDegraded = "probe-replica-degraded",
  /*
   * A probe whose clock is more than 30 seconds off OneUptime's when it
   * checked in (#12967, ProbeClockSkew): one finding a probe.
   */
  ProbeClockSkew = "probe-clock-skew",
  /*
   * A probe that reached the internet and lost it (#12957, ProbeEgress):
   * one finding a probe.
   */
  ProbeEgressLost = "probe-egress-lost",
  /*
   * A probe that failed most of its checks of monitors another probe saw
   * up in the last ten minutes (#12957, ProbeDisagreement): one a probe.
   */
  ProbeDisagreement = "probe-disagreement",
  SharedVisitorAddresses = "shared-visitor-addresses",
  /*
   * The Admin Dashboard opened at another address than HTTP_PROTOCOL://HOST
   * (#12777, OpenedAddress): only in the answer to the Admin Dashboard's
   * GET, which says where it was opened, and in the card itself.
   */
  AddressMismatch = "address-mismatch",
  /*
   * Live updates, tested from the admin's browser (#12776,
   * LiveUpdatesCheck): made by the Admin Dashboard only, never the server.
   */
  LiveUpdatesWebSocketBlocked = "live-updates-websocket-blocked",
  LiveUpdatesCutOff = "live-updates-cut-off",
  LiveUpdatesUnreachable = "live-updates-unreachable",
  /*
   * Live updates connections the App servers refused in the last hour
   * (#12776, Types/Realtime/RealtimeConnectionErrors).
   */
  RealtimeConnectionErrors = "realtime-connection-errors",
  /*
   * A day of live updates connections, none of which had a WebSocket
   * (#12976, Types/Realtime/RealtimeTransports): a proxy in front of
   * OneUptime blocks it. One that has one clears it.
   */
  LiveUpdatesLongPollingOnly = "live-updates-long-polling-only",
  /*
   * What the proxy in front of OneUptime does not let through, as the
   * address check found it (#12976, AddressCheck): the host name, the
   * scheme, WebSocket, request bodies of 50 MB, OTLP over gRPC. Made by the
   * check `npm run doctor`, diagnose.sh and Admin > Health > Network &
   * domains ask for (AddressCheckFindings), never by the server on its own.
   */
  ProxyRewritesHost = "proxy-rewrites-host",
  ProxyDropsForwardedProto = "proxy-drops-forwarded-proto",
  ProxyBlocksWebSocket = "proxy-blocks-websocket",
  ProxyLimitsRequestSize = "proxy-limits-request-size",
  ProxyBlocksGrpc = "proxy-blocks-grpc",
  /*
   * What the last Network check found (#12778, NetworkCheck): names that do
   * not resolve, a host that cannot be connected to, a certificate that is
   * not trusted, a proxy that does not open the way. A host's own carries
   * `-<service>-<host>-<port>`.
   */
  NetworkDnsFailed = "network-dns-failed",
  NetworkUnreachable = "network-unreachable",
  NetworkTlsFailed = "network-tls-failed",
  NetworkProxyFailed = "network-proxy-failed",
  InsecureTlsBypass = "insecure-tls-bypass",
  /*
   * The certificate authorities of your own OneUptime trusts (#12974,
   * TrustedCaCertificatesHealth): the file NODE_EXTRA_CA_CERTS names cannot
   * be read or holds no certificate, or one of them expires soon or has. A
   * certificate's own carries `-<its fingerprint>`.
   */
  TrustedCaCertificatesUnreadable = "trusted-ca-certificates-unreadable",
  TrustedCaCertificateExpiry = "trusted-ca-certificate-expiry",
  // PostgreSQL reached over TLS without checking its certificate (#12856).
  DatabaseTlsUnverified = "database-tls-unverified",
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
  /*
   * The certificate people get at HOST, read from the server itself
   * (#12970): whoever ends TLS - OneUptime's ingress, a proxy, a load
   * balancer, cert-manager.
   */
  TlsServedCertificate = "tls-served-certificate",
  EnterpriseLicenseExpiring = "enterprise-license-expiring",
  ExtendedSendingChannelFailing = "extended-sending-channel-failing",
  /*
   * Twilio's callbacks (#12940, TwilioCallbacks): a kind of them refused in
   * the last day - each kind's carries `-<kind>` - or none arriving at all.
   */
  TwilioCallbacksRefused = "twilio-callbacks-refused",
  TwilioCallbacksNotReaching = "twilio-callbacks-not-reaching",
  /*
   * A custom notification channel whose pages fail (#12943):
   * "custom-channel-failing-<id>", one finding a channel.
   */
  CustomChannelFailing = "custom-channel-failing",
  /*
   * On-call pages failing across every project in the last hour (#12948):
   * at least ON_CALL_PAGES_FAILING_MIN_COUNT, and at least
   * ON_CALL_PAGES_FAILING_MIN_SHARE of those sent, with their top reasons.
   */
  OnCallPagesFailing = "on-call-pages-failing",
  // On-call policy runs that never started in the last hour, so they paged nobody (#12948).
  OnCallPolicyRunsNotStarted = "on-call-policy-runs-not-started",
  /*
   * The server's own emails of the last 24 hours that recipients marked as
   * spam, past the rate mail services review an account at (#12950), and
   * those that bounced for good, past theirs.
   */
  EmailComplaintRateHigh = "email-complaint-rate-high",
  EmailBounceRateHigh = "email-bounce-rate-high",
  /*
   * The Slack or Microsoft Teams app the server runs with, refused or set
   * up in part (#12944): "workspace-app-failing-<app>-<problem>", one
   * finding a problem.
   */
  WorkspaceAppFailing = "workspace-app-failing",
  /*
   * Nobody is told when the server's email stops working: no master admin
   * has a device push reaches, and no number is texted (#12787). Read from
   * the server setup checklist's Outage notifications step.
   */
  OutageNotificationsReachNobody = "outage-notifications-reach-nobody",
  UpdateAvailable = "update-available",
  /*
   * A check whose own read failed, so it could not run (#12759): its
   * finding's id is this and the check's ("unchecked-clickhouse-disk"),
   * one finding a check.
   */
  Unchecked = "unchecked",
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
  /*
   * Whether each scheduled job runs, and how its runs end (#12929): listed
   * only when the records of their runs were read.
   */
  ScheduledJobs = "scheduled-jobs",
  /*
   * Whether any queue's jobs keep failing (#12932): listed only when each
   * queue's failures were read.
   */
  QueueJobFailures = "queue-job-failures",
  // Whether OneUptime's own checks ran lately (#12927): listed only when read.
  OwnChecks = "own-checks",
  // The server's processes and their restarts (#12763): listed only when read.
  Processes = "processes",
  // Whether the heartbeat someone outside watches was taken (#12784), where one is sent.
  SelfHeartbeat = "self-heartbeat",
  // What the scheduled doctor last reported from the host and the cluster (#12820).
  HostChecks = "host-checks",
  // Live updates connections the App servers refused (#12776).
  RealtimeConnections = "realtime-connections",
  Receiving = "receiving",
  TelemetryRefusals = "telemetry-refusals",
  Clocks = "clocks",
  GlobalProbes = "global-probes",
  ProbeFleet = "probe-fleet",
  // Whether people sign in from one private proxy address (TRUSTED_PROXY_HOPS).
  SharedVisitorAddresses = "shared-visitor-addresses",
  // Whether the global Runners heartbeat (#12963): listed only when read.
  GlobalRunners = "global-runners",
  RuntimeConfig = "runtime-config",
  TlsCertificates = "tls-certificates",
  EnterpriseLicense = "enterprise-license",
  ExtendedSendingChannels = "extended-sending-channels",
  // Twilio's callbacks, refused or not arriving (#12940): listed only when both were read.
  TwilioCallbacks = "twilio-callbacks",
  CustomChannels = "custom-channels",
  // How every project's on-call pages went in the last hour (#12948): listed only when read.
  NotificationDelivery = "notification-delivery",
  /*
   * The Slack and Microsoft Teams apps the server runs with (#12944): each
   * one's problems. A server that keeps no server setup checklist of its
   * own reads them on their own; this one reads them with the checklist.
   */
  WorkspaceApps = "workspace-apps",
  Version = "version",
  ServerSetup = "server-setup",
}

/*
 * Each check's name, as a reader lists the checks that could not run
 * (#12759): the title of its findings, where it has some.
 */
export const INSTALLATION_HEALTH_CHECK_TITLES: Readonly<
  Record<InstallationHealthCheck, string>
> = {
  [InstallationHealthCheck.Postgres]: translationKey("PostgreSQL"),
  [InstallationHealthCheck.Clickhouse]: translationKey("ClickHouse"),
  [InstallationHealthCheck.Valkey]: translationKey("Valkey"),
  [InstallationHealthCheck.QueueValkey]: translationKey("Queue Valkey"),
  [InstallationHealthCheck.ValkeyHealth]: translationKey("Valkey health"),
  [InstallationHealthCheck.PostgresHealth]: translationKey("PostgreSQL health"),
  [InstallationHealthCheck.ClickhouseHealth]:
    translationKey("ClickHouse health"),
  [InstallationHealthCheck.Migrations]: translationKey("Database migrations"),
  [InstallationHealthCheck.ClickhouseDisk]: translationKey("ClickHouse disk"),
  [InstallationHealthCheck.Queues]: translationKey("Background jobs"),
  [InstallationHealthCheck.QueueWorkers]: translationKey("Queue workers"),
  [InstallationHealthCheck.ScheduledJobs]: translationKey("Scheduled jobs"),
  /*
   * Not its finding's "Background jobs", which names the Queues check: the
   * title of the card that lists the jobs that failed (#12932).
   */
  [InstallationHealthCheck.QueueJobFailures]: translationKey(
    "Background jobs that failed",
  ),
  [InstallationHealthCheck.OwnChecks]: translationKey("OneUptime's own checks"),
  // The server's processes (#12763), as the Versions page names them.
  [InstallationHealthCheck.Processes]: translationKey("Server processes"),
  [InstallationHealthCheck.SelfHeartbeat]: translationKey("Heartbeat"),
  [InstallationHealthCheck.HostChecks]: translationKey(
    "Reports from the host and the cluster",
  ),
  [InstallationHealthCheck.RealtimeConnections]: translationKey("Live updates"),
  [InstallationHealthCheck.Receiving]: translationKey(
    "Downtime and lost telemetry",
  ),
  [InstallationHealthCheck.TelemetryRefusals]:
    translationKey("Telemetry refusals"),
  [InstallationHealthCheck.Clocks]: translationKey("Clock comparison"),
  [InstallationHealthCheck.GlobalProbes]: translationKey("Global probes"),
  [InstallationHealthCheck.ProbeFleet]: translationKey("Probe replica health"),
  [InstallationHealthCheck.SharedVisitorAddresses]: translationKey(
    "Shared visitor address",
  ),
  [InstallationHealthCheck.GlobalRunners]: translationKey("Global Runners"),
  [InstallationHealthCheck.RuntimeConfig]: translationKey(
    "Environment configuration",
  ),
  [InstallationHealthCheck.TlsCertificates]: translationKey("TLS certificate"),
  [InstallationHealthCheck.EnterpriseLicense]:
    translationKey("Enterprise license"),
  [InstallationHealthCheck.ExtendedSendingChannels]:
    translationKey("Messaging channel"),
  // Twilio's callbacks, refused or not arriving (#12940).
  [InstallationHealthCheck.TwilioCallbacks]: translationKey("Twilio callbacks"),
  [InstallationHealthCheck.CustomChannels]: translationKey("Custom channel"),
  [InstallationHealthCheck.NotificationDelivery]: translationKey(
    "Notification delivery",
  ),
  [InstallationHealthCheck.WorkspaceApps]: WORKSPACE_APPS_TITLE,
  [InstallationHealthCheck.Version]: translationKey("Version"),
  [InstallationHealthCheck.ServerSetup]: translationKey("Server setup"),
};

/*
 * A CHECK THAT COULD NOT RUN (#12759), AND WHY.
 *
 * A reader that fails answers its fallback, so one datastore down never
 * hides the rest - and its fallback says nothing, which read as all right.
 * So each check that could not run is named in the answer's `unchecked`,
 * with why, and left out of `checked`; and no reader says everything looks
 * right while one is. A check whose own read failed is a finding too,
 * worth a look, so the gap shows wherever findings do - in an older
 * `npm run doctor` as well. One left out because a datastore it needs does
 * not answer is not: that datastore's finding says so, and fixing it is
 * the fix.
 */
export enum InstallationHealthUncheckedReason {
  // Its read failed: `error` says how.
  Failed = "failed",
  // It needs a datastore that does not answer: `datastore` names it.
  DatastoreDown = "datastore-down",
  // Valkey did not list its connections (CLIENT LIST): who works the queues is not known.
  ConnectionsUnlisted = "connections-unlisted",
  // Some ClickHouse replicas did not answer: `replicas` names them.
  ReplicasUnanswered = "replicas-unanswered",
  // Its read did not answer within its deadline (#12760): `seconds` says how long it had.
  TimedOut = "timed-out",
}

// Why a check could not run, in English with {{placeholders}}.
export const INSTALLATION_HEALTH_UNCHECKED_WORDS: Readonly<
  Record<InstallationHealthUncheckedReason, string>
> = {
  [InstallationHealthUncheckedReason.Failed]: translationKey(
    "Could not be checked: {{error}}",
  ),
  [InstallationHealthUncheckedReason.DatastoreDown]: translationKey(
    "Could not be checked, as {{datastore}} does not answer.",
  ),
  [InstallationHealthUncheckedReason.ConnectionsUnlisted]: translationKey(
    "Could not be checked: Valkey did not list its connections (CLIENT LIST), so whether a server takes jobs from each queue is not known. Some managed Valkey and Redis services never list them.",
  ),
  [InstallationHealthUncheckedReason.ReplicasUnanswered]: translationKey(
    "Could not be checked on {{replicas}}, which did not answer.",
  ),
  [InstallationHealthUncheckedReason.TimedOut]: translationKey(
    "Could not be checked: no answer within {{seconds}}.",
  ),
};

// The fix of a check whose own read failed, of one that some ClickHouse replicas did not answer, and of one that ran out of time.
export const INSTALLATION_HEALTH_UNCHECKED_FIX: Readonly<{
  failed: string;
  replicasUnanswered: string;
  timedOut: string;
}> = {
  failed: translationKey(
    "Read the app's log for the reason, then check again.",
  ),
  replicasUnanswered: translationKey(
    "Check that every ClickHouse replica is running, and read its log for the reason.",
  ),
  timedOut: translationKey(
    "Check that the datastores it reads are not overloaded, then check again.",
  ),
};

// A check that could not run, and why, as the server read it.
export interface InstallationHealthUncheckedFact {
  check: InstallationHealthCheck;
  reason: InstallationHealthUncheckedReason;
  // Failed: the first line of what failed, without secrets.
  error?: string | undefined;
  // DatastoreDown: the datastore, by its check (Postgres, Clickhouse, Valkey, QueueValkey).
  datastore?: InstallationHealthCheck | undefined;
  // ReplicasUnanswered: the replicas, by host, or how many of how many.
  replicas?: Array<string> | undefined;
  // TimedOut: the seconds its read had.
  seconds?: number | undefined;
}

/*
 * A datastore that did not answer its ping within its deadline, and the
 * seconds it had (#12760): it does not answer, and its finding says it was
 * too slow, as one that takes connections and hangs is.
 */
export interface InstallationHealthSlowPing {
  check: InstallationHealthCheck;
  seconds: number;
}

/*
 * Why a datastore's ping failed (#12767): the kind of error, its code, and
 * its first line without a connection string or a secret. Its finding says
 * what happened, and the fix for that reason.
 */
export interface InstallationHealthDatastoreError {
  check: InstallationHealthCheck;
  kind: InstallationHealthDatastoreErrorKind;
  code?: string | null | undefined;
  error: string;
}

/*
 * A check that could not run, in the answer: its name and why, in English
 * with {{placeholders}} for the Admin Dashboard to translate, and filled
 * for a terminal.
 */
export interface InstallationHealthUnchecked {
  check: InstallationHealthCheck;
  title: string;
  words: string;
  values: Record<string, string>;
  /*
   * A count the Admin Dashboard writes in its reader's plural, as a
   * finding's (#12760): `values` has it in English. Left out without one.
   */
  plurals?: Record<string, InstallationHealthPlural> | undefined;
  sentence: string;
}

/*
 * The Admin Dashboard pages the findings are fixed on: each a route of the
 * Admin Dashboard (InstallationHealthAdminPaths.test.ts). A finding no page
 * is about - the visitor addresses, TLS and environment settings - links
 * none, and its guide says how instead: /admin/settings/host, where six of
 * them pointed, draws Settings > Authentication (#12791).
 */
export const INSTALLATION_HEALTH_ADMIN_PATHS: {
  postgres: string;
  redis: string;
  clickhouse: string;
  queues: string;
  processes: string;
  versions: string;
  overview: string;
  capacity: string;
  scheduledJobs: string;
  delivery: string;
  migrations: string;
  probes: string;
  globalProbes: string;
  globalRunners: string;
  configuration: string;
  license: string;
  whatsapp: string;
  telegram: string;
  customChannels: string;
  setup: string;
} = {
  postgres: "/admin/health/postgres",
  redis: "/admin/health/redis",
  clickhouse: "/admin/health/clickhouse",
  queues: "/admin/health/queues",
  // Every server process, its restarts and its failed boots (#12763).
  processes: "/admin/health/processes",
  // Every part of OneUptime and the release it runs (#12772).
  versions: "/admin/health/versions",
  /*
   * OneUptime Health's first page, which lists every finding: where the
   * audit log's finding offers Retry on the Community Edition (#12933), and
   * where an alert about a finding whose title is no link takes the admin.
   */
  overview: "/admin/health",
  capacity: "/admin/health/capacity",
  // Every scheduled job and how its runs went, on every edition (#12929).
  scheduledJobs: "/admin/health/scheduled-jobs",
  // How every project's notifications went, and why they failed (#12948).
  delivery: "/admin/health/delivery",
  migrations: "/admin/health/migrations",
  probes: "/admin/health/probes",
  // Where a global probe is moved off of, or deleted (#12953).
  globalProbes: "/admin/settings/probes",
  globalRunners: "/admin/settings/global-runners",
  /*
   * Every setting and the value it runs with (#12880); a setting's own row
   * is "/admin/settings/configuration#<NAME>".
   */
  configuration: "/admin/settings/configuration",
  license: "/admin/settings/license",
  whatsapp: "/admin/settings/whatsapp",
  telegram: "/admin/settings/telegram",
  customChannels: "/admin/settings/custom-channels",
  setup: SERVER_SETUP_ADMIN_PATHS.setup,
};

// Where each check is looked into, for its finding when it could not run (#12759).
export const INSTALLATION_HEALTH_CHECK_ADMIN_PATHS: Readonly<
  Partial<Record<InstallationHealthCheck, string>>
> = {
  [InstallationHealthCheck.ValkeyHealth]: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
  [InstallationHealthCheck.PostgresHealth]:
    INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
  [InstallationHealthCheck.ClickhouseHealth]:
    INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
  [InstallationHealthCheck.Migrations]:
    INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
  [InstallationHealthCheck.ClickhouseDisk]:
    INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
  [InstallationHealthCheck.Queues]: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
  [InstallationHealthCheck.QueueWorkers]:
    INSTALLATION_HEALTH_ADMIN_PATHS.queues,
  [InstallationHealthCheck.OwnChecks]: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
  [InstallationHealthCheck.Processes]:
    INSTALLATION_HEALTH_ADMIN_PATHS.processes,
  [InstallationHealthCheck.GlobalProbes]:
    INSTALLATION_HEALTH_ADMIN_PATHS.probes,
  [InstallationHealthCheck.ProbeFleet]: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
  // The Delivery page says the same when the counts could not be read (#12948).
  [InstallationHealthCheck.NotificationDelivery]:
    INSTALLATION_HEALTH_ADMIN_PATHS.delivery,
};

export const INSTALLATION_HEALTH_GUIDES: {
  probeBehind: string;
  globalRunners: string;
  upgrading: string;
  updateTheQuickstart: string;
  datastoreVersions: string;
  tlsCertificates: string;
  clickhouseRetention: string;
  clickhouseRefusesTelemetry: string;
  clickhouseDiskForecast: string;
  changedDefaults: string;
  queueWorkers: string;
  processes: string;
  versions: string;
  scheduledJobs: string;
  backgroundJobsFailing: string;
  auditLogEntriesNotStored: string;
  selfHeartbeat: string;
  selfHeartbeatOnKubernetes: string;
  encryptionSecretMismatch: string;
  registerProbeKey: string;
  oneuptimeSecret: string;
  datastorePasswords: string;
  inboundEmailSecret: string;
  runMigrationsAgain: string;
  address: string;
  proxy: string;
  network: string;
  twilioCallbacksRefused: string;
  twilioCallbacksNotReaching: string;
} = {
  probeBehind: "/docs/probe/custom-probe#a-probe-is-behind",
  // What a global Runner that stopped heartbeating means, and its fix (#12963).
  globalRunners:
    "/docs/runbooks/agents#when-a-global-runner-stops-heartbeating",
  upgrading: "/docs/installation/upgrading",
  /*
   * The standalone quickstart's update, which the upgrading guide does not
   * cover: download the file again, pull, up -d.
   */
  updateTheQuickstart:
    "/docs/installation/docker-compose#update-the-quickstart",
  // The versions OneUptime runs its datastores on, and moving them (#12893).
  datastoreVersions: "/docs/installation/upgrading#datastore-versions",
  // HTTPS, by Let's Encrypt or at a proxy of one's own (#12970).
  tlsCertificates: "/docs/installation/self-hosting-guide#turn-on-https",
  // Telemetry ClickHouse keeps past its retention (#12779).
  clickhouseRetention:
    "/docs/self-hosted/clickhouse-disk#telemetry-past-its-retention",
  // Inserts ClickHouse refuses: read-only tables, Keeper, distributed inserts (#12765, #12794).
  clickhouseRefusesTelemetry:
    "/docs/self-hosted/clickhouse-disk#when-clickhouse-refuses-telemetry",
  // When ClickHouse's disk fills, and what the forecast reads (#12799).
  clickhouseDiskForecast: "/docs/self-hosted/clickhouse-disk#when-it-fills",
  changedDefaults:
    "/docs/installation/upgrading#settings-whose-default-changed",
  // Who works the queues on each install, and what to do when none does (#12927).
  queueWorkers:
    "/docs/self-hosted/architecture#when-no-server-works-the-queues",
  // A process that keeps restarting, runs short of memory or blocks (#12763).
  processes: "/docs/self-hosted/architecture#when-a-process-keeps-restarting",
  // Processes, settings or global probes that do not match the server (#12772).
  versions:
    "/docs/self-hosted/architecture#when-parts-of-oneuptime-run-different-releases-or-settings",
  // A scheduled job that stops, or keeps failing (#12929).
  scheduledJobs:
    "/docs/self-hosted/architecture#when-a-scheduled-job-stops-or-keeps-failing",
  // A queue whose jobs keep failing (#12932).
  backgroundJobsFailing:
    "/docs/self-hosted/architecture#when-background-jobs-keep-failing",
  // Audit log entries ClickHouse did not store, kept to be retried (#12933).
  auditLogEntriesNotStored:
    "/docs/self-hosted/architecture#when-audit-log-entries-could-not-be-stored",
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
  // A failed or unfinished migration, on each install (#12889).
  runMigrationsAgain: "/docs/installation/upgrading#run-the-migrations-again",
  // HOST and HTTP_PROTOCOL, on Docker Compose and in the Helm values, side by side.
  address: SERVER_SETUP_GUIDES.https,
  // What a proxy in front of OneUptime passes on, live updates' included.
  proxy: "/docs/installation/docker-compose#configure-the-proxy",
  // What OneUptime's server connects to, and through which proxy (#12778).
  network:
    "/docs/self-hosted/private-network-access#other-outbound-connections",
  // What OneUptime Health says of Twilio's callbacks, and how to publish them (#12940).
  twilioCallbacksRefused:
    "/docs/self-hosted/twilio-integration#3-configure-network-access",
  twilioCallbacksNotReaching:
    "/docs/self-hosted/twilio-integration#publish-callbacks-from-a-private-deployment",
};

/*
 * ClickHouse's disk: below this share free it is something to fix, below
 * the other worth a look. ClickHouse stops taking writes when a disk fills,
 * and merges need room of their own.
 */
export const CLICKHOUSE_DISK_FIX_FREE_PERCENT: number = 10;
export const CLICKHOUSE_DISK_WARN_FREE_PERCENT: number = 20;

/*
 * ClickHouse's disk's fix on a server that says how it was installed
 * (#12783): the Helm value that sizes its volume, or the Docker Compose
 * server's own disk. A server that cannot tell keeps the catalogue's fix.
 * On Docker Compose the images of earlier releases, which each update used
 * to leave behind, usually fill the same disk: removing them comes first
 * (#12845). The quickstart has no npm run cleanup, so its words name what
 * Docker shows and removes itself (#13059).
 */
export const INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX: Readonly<{
  kubernetes: string;
  dockerCompose: string;
  dockerComposeQuickstart: string;
}> = {
  kubernetes: translationKey(
    "Raise clickhouse.persistence.size in the Helm values (clickhouseOperator.altinity.persistence.size with the Altinity operator) and run helm upgrade. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.",
  ),
  dockerCompose: translationKey(
    "Run npm run cleanup on the server first: it removes the images of earlier OneUptime releases that no container uses, and Docker usually keeps its images on ClickHouse's disk. If that frees too little, grow the disk of the server Docker Compose runs on: ClickHouse keeps its data in the clickhouse volume there. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.",
  ),
  dockerComposeQuickstart: translationKey(
    "Remove the images of earlier OneUptime releases that no container uses first: Docker usually keeps its images on ClickHouse's disk, docker system df shows how much room they take, and docker image prune removes those left with no tag. If that frees too little, grow the disk of the server compose.quickstart.yml runs on: ClickHouse keeps its data in the clickhouse volume there. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.",
  ),
};

/*
 * ClickHouse's read-only tables (#12765): how many, in the reader's plural
 * ("{{readOnly}}"), and the words when they lost their Keeper session.
 */
export const INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_TABLES: InstallationHealthPluralWords =
  {
    one: translationKey("{{count}} ClickHouse table is read-only"),
    other: translationKey("{{count}} ClickHouse tables are read-only"),
  };

export const INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_SESSION_EXPIRED_WORDS: string =
  translationKey(
    "{{readOnly}} ({{tables}}) because ClickHouse lost its Keeper session. ClickHouse refuses every insert into a read-only table, so that telemetry is not saved.",
  );

// Refused inserts whose rows OneUptime keeps until ClickHouse takes them. Only the Rust server keeps them.
export const INSTALLATION_HEALTH_CLICKHOUSE_INSERTS_KEPT_WORDS: string =
  translationKey(
    "ClickHouse refused inserts into {{tables}}: {{error}}, most recently at {{time}}. OneUptime has kept that telemetry since {{since}}, and saves it once ClickHouse takes it.",
  );

// The files ClickHouse holds for its shards ("{{files}}").
export const INSTALLATION_HEALTH_CLICKHOUSE_QUEUED_FILES: InstallationHealthPluralWords =
  {
    one: translationKey("{{count}} file"),
    other: translationKey("{{count}} files"),
  };

/*
 * A refused insert's fix when ClickHouse no longer takes OneUptime's
 * password (AUTHENTICATION_FAILED). Each other refusal's fix is the fix of
 * what causes it: a full disk's, by how the server was installed; a
 * read-only table's; Keeper's.
 */
export const INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX: string =
  translationKey(
    "ClickHouse no longer takes OneUptime's user name and password. Set CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env, or the ClickHouse user and password in the Helm values, to the ones ClickHouse has, and restart OneUptime.",
  );

// The same, for this install only (InstallKindWords, #12793).
export const INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX_ON: InstallKindWords =
  {
    [ServerInstallKind.DockerCompose]: translationKey(
      "ClickHouse no longer takes OneUptime's user name and password. Set CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env to the ones ClickHouse has, and run npm start.",
    ),
    [ServerInstallKind.Kubernetes]: translationKey(
      "ClickHouse no longer takes OneUptime's user name and password. Set the ClickHouse user and password in the Helm values to the ones ClickHouse has, and run helm upgrade.",
    ),
    /*
     * The quickstart's ClickHouse password is in its server-secrets volume,
     * which each service reads when it starts (#13059).
     */
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "ClickHouse no longer takes OneUptime's user name and password. Set CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in .env beside compose.quickstart.yml to the ones ClickHouse has, then run docker compose -f compose.quickstart.yml up -d and docker compose -f compose.quickstart.yml restart, so every service reads them.",
    ),
  };

/*
 * The fix of an address mismatch (#12777) on a server that can tell how it
 * was installed (ServerInstallKind): its own settings, and how to apply them.
 * The catalogue's entry gives the quickstart's as its fixOn (#13059).
 */
export const INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX: Readonly<{
  dockerCompose: string;
  kubernetes: string;
  dockerComposeQuickstart: string;
}> = {
  dockerCompose: translationKey(
    "If people open OneUptime at {{openedAt}}, set HOST={{openedHost}} and HTTP_PROTOCOL={{openedProtocol}} in config.env, then run npm start. Otherwise, open OneUptime at {{linksAt}}.",
  ),
  kubernetes: translationKey(
    "If people open OneUptime at {{openedAt}}, set host to {{openedHost}} and httpProtocol to {{openedProtocol}} in your Helm values, then run helm upgrade. Otherwise, open OneUptime at {{linksAt}}.",
  ),
  dockerComposeQuickstart: translationKey(
    "If people open OneUptime at {{openedAt}}, set HOST={{openedHost}} and HTTP_PROTOCOL={{openedProtocol}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. Otherwise, open OneUptime at {{linksAt}}.",
  ),
};

/*
 * A Slack or Microsoft Teams app's fix on the standalone quickstart
 * (compose.quickstart.yml, #13059), for each problem whose fix
 * (WORKSPACE_APP_PROBLEM_WORDS) names config.env or a Helm value, or sets
 * a setting and restarts OneUptime (#13405): its settings go in the .env
 * beside compose.quickstart.yml, and up -d applies them. Each has the same
 * {{placeholders}} as the fix it stands in for; the other problems' fixes
 * hold on the quickstart as they are.
 * workspaceAppFindings picks them; the catalogue's entry, a setting left
 * unset, names its own.
 */
export const INSTALLATION_HEALTH_WORKSPACE_APP_SETTING_MISSING_FIX_ON: InstallKindWords =
  {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Set {{setting}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  };

export const INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON: Readonly<
  Partial<Record<WorkspaceAppProblem, InstallKindWords>>
> = {
  [WorkspaceAppProblem.SettingMissing]:
    INSTALLATION_HEALTH_WORKSPACE_APP_SETTING_MISSING_FIX_ON,
  [WorkspaceAppProblem.SigningSecretRefused]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Set SLACK_APP_SIGNING_SECRET in .env beside compose.quickstart.yml to the Signing Secret under Basic Information on your Slack app's page, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  [WorkspaceAppProblem.ClientCredentialsRefused]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Set SLACK_APP_CLIENT_ID and SLACK_APP_CLIENT_SECRET in .env beside compose.quickstart.yml to the Client ID and Client Secret under Basic Information on your Slack app's page, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  [WorkspaceAppProblem.SecretExpired]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Create a new client secret under Certificates & secrets of the app's registration in Microsoft Entra ID, set MICROSOFT_TEAMS_APP_CLIENT_SECRET in .env beside compose.quickstart.yml to its value, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  [WorkspaceAppProblem.SecretInvalid]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Set MICROSOFT_TEAMS_APP_CLIENT_SECRET in .env beside compose.quickstart.yml to the secret's Value, not its Secret ID, from Certificates & secrets in Microsoft Entra ID, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  [WorkspaceAppProblem.AppNotFound]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "In .env beside compose.quickstart.yml, set MICROSOFT_TEAMS_APP_CLIENT_ID to the app's Application (client) ID and MICROSOFT_TEAMS_APP_TENANT_ID to its Directory (tenant) ID, from the app's Overview in Microsoft Entra ID, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  [WorkspaceAppProblem.TenantNotFound]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Set MICROSOFT_TEAMS_APP_TENANT_ID in .env beside compose.quickstart.yml to the Directory (tenant) ID on the app's Overview in Microsoft Entra ID, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  [WorkspaceAppProblem.SignInRefused]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Check MICROSOFT_TEAMS_APP_CLIENT_ID, MICROSOFT_TEAMS_APP_CLIENT_SECRET and MICROSOFT_TEAMS_APP_TENANT_ID in .env beside compose.quickstart.yml against the app's registration in Microsoft Entra ID, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  [WorkspaceAppProblem.BotAppIdMismatch]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "In the Azure portal, open the Azure Bot whose messaging endpoint is this server: its Configuration shows the Microsoft App ID Teams' messages are for. Set MICROSOFT_TEAMS_APP_CLIENT_ID, MICROSOFT_TEAMS_APP_CLIENT_SECRET and MICROSOFT_TEAMS_APP_TENANT_ID in .env beside compose.quickstart.yml to that app's registration, then run docker compose -f compose.quickstart.yml up -d. The finding clears when the bot next accepts a message from Teams: send it one.",
    ),
  },
  [WorkspaceAppProblem.BotCloudMismatch]: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Set MICROSOFT_TEAMS_CLOUD in .env beside compose.quickstart.yml to the cloud your Azure Bot is in: leave it empty, or set gcc, for Azure's public cloud; set gcc-high or dod for Azure Government. Then run docker compose -f compose.quickstart.yml up -d. The finding clears when the bot next accepts a message from Teams: send it one.",
    ),
  },
};

/*
 * A queue with more jobs than this waiting is behind, when how long its
 * oldest job has waited could not be read (#12931). BullMQ keeps the last
 * 100 failed jobs of every queue, so a count of failed jobs says nothing
 * about now; a backlog that grows does.
 */
export const QUEUE_BACKLOG_LIMIT: number = QUEUE_BACKLOG_COUNT_LIMIT;

/*
 * Day 2 Operations root-cause thresholds (#12025). Valkey's memory and
 * PostgreSQL's connections are judged by OneUptime Health's one rule
 * (HealthThresholds, #12768): worth a look where Health > Capacity says
 * near the limit, something to fix where things break.
 */
export const VALKEY_MEMORY_WARN_PERCENT: number =
  VALKEY_MEMORY_NEAR_LIMIT_PERCENT;
export { VALKEY_MEMORY_FIX_PERCENT };
export const VALKEY_REJECTED_CONNECTIONS_FIX_COUNT: number = 100;

export const POSTGRES_CONNECTIONS_WARN_PERCENT: number =
  POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT;
export { POSTGRES_CONNECTIONS_FIX_PERCENT };
// Of waits longer than 30 seconds, for a lock that is not advisory (#12780).
export const POSTGRES_BLOCKED_QUERIES_FIX_COUNT: number =
  POSTGRES_LOCK_WAITS_FIX_COUNT;
export const POSTGRES_XID_WRAPAROUND_LIMIT: number = 2_000_000_000;
export const POSTGRES_WRAPAROUND_WARN_PERCENT: number = 50;
export const POSTGRES_WRAPAROUND_FIX_PERCENT: number = 75;

export const CLICKHOUSE_FAILED_MUTATIONS_FIX_COUNT: number = 5;
export const CLICKHOUSE_PARTITION_PARTS_WARN_LIMIT: number = 150;
export const CLICKHOUSE_PARTITION_PARTS_FIX_LIMIT: number = 250;

export const TLS_CERT_REPEATED_FAILURE_FIX_COUNT: number = 3;
export const ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS: number = 14;

/*
 * What each finding says: the title, what is wrong and why, and the fix.
 * `fixOn`: the fix in the words of each install, when its steps differ
 * between Docker Compose and Kubernetes; `fix` then names both, for a
 * server that cannot tell (InstallKindWords, #12793).
 *
 * `guide`: where the finding is explained (#12794), a docs section that
 * says how to confirm and fix it, with the commands for Docker Compose and
 * for Kubernetes (InstallationHealthGuides); `guideOn`, each install's own,
 * when each has a page of its own. Every entry has a guide, and an entry
 * added later must have one too: App/Tests/FeatureSet/Docs/
 * InstallationHealthGuides.test.ts fails for a guide that is not a section
 * of the docs, or that leaves out Docker Compose or Kubernetes. Every
 * finding links its entry's guide (getGuide) unless its builder names
 * another. The Admin Dashboard shows it as "Read the guide", and
 * `npm run doctor` and diagnose.sh print it under the finding.
 */
export const INSTALLATION_HEALTH_WORDS: Readonly<
  Record<
    InstallationHealthFindingId,
    {
      title: string;
      words: string;
      fix: string;
      fixOn?: InstallKindWords;
      guide: string;
      guideOn?: InstallKindWords;
    }
  >
> = {
  [InstallationHealthFindingId.Postgres]: {
    title: translationKey("PostgreSQL"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgres,
    words: translationKey(
      "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
    ),
    fix: translationKey(
      "Check that PostgreSQL is running, and read its log for the reason.",
    ),
  },
  [InstallationHealthFindingId.Clickhouse]: {
    title: translationKey("ClickHouse"),
    guide: ONEUPTIME_HEALTH_GUIDES.clickhouse,
    words: translationKey(
      "ClickHouse does not answer, so logs, metrics, traces and monitor results are not saved.",
    ),
    fix: translationKey(
      "Check that ClickHouse is running, and read its log for the reason.",
    ),
  },
  [InstallationHealthFindingId.Valkey]: {
    title: translationKey("Valkey"),
    guide: ONEUPTIME_HEALTH_GUIDES.valkey,
    words: translationKey(
      "Valkey does not answer, so background jobs and live updates stop.",
    ),
    fix: translationKey(
      "Check that Valkey is running, and read its log for the reason.",
    ),
  },
  [InstallationHealthFindingId.QueueValkey]: {
    title: translationKey("Queue Valkey"),
    guide: ONEUPTIME_HEALTH_GUIDES.valkey,
    words: translationKey(
      "Queue Valkey does not answer, so background jobs, telemetry ingestion and probe updates stop.",
    ),
    fix: translationKey(
      "Check that the Valkey configured by VALKEY_QUEUE_HOST is running and reachable, and read its log for the reason.",
    ),
  },
  // A datastore's version (#12893): DatastoreVersionHealth has the words.
  [InstallationHealthFindingId.DatastoreVersionUnsupported]: {
    title: DATASTORE_VERSION_TITLE,
    guide: INSTALLATION_HEALTH_GUIDES.datastoreVersions,
    words: DATASTORE_VERSION_WORDS.unsupported.words,
    fix: DATASTORE_VERSION_WORDS.unsupported.fix,
  },
  [InstallationHealthFindingId.DatastoreVersionEndOfLife]: {
    title: DATASTORE_VERSION_TITLE,
    guide: INSTALLATION_HEALTH_GUIDES.datastoreVersions,
    words: DATASTORE_VERSION_WORDS.endOfLife.words,
    fix: DATASTORE_VERSION_WORDS.endOfLife.fix,
    fixOn: {
      [ServerInstallKind.DockerCompose]:
        DATASTORE_VERSION_WORDS.endOfLife.fixOnDockerCompose,
      [ServerInstallKind.Kubernetes]:
        DATASTORE_VERSION_WORDS.endOfLife.fixOnKubernetes,
      [ServerInstallKind.DockerComposeQuickstart]:
        DATASTORE_VERSION_WORDS.endOfLife.fixOnDockerComposeQuickstart,
    },
  },
  [InstallationHealthFindingId.DatastoreVersionUntested]: {
    title: DATASTORE_VERSION_TITLE,
    guide: INSTALLATION_HEALTH_GUIDES.datastoreVersions,
    words: DATASTORE_VERSION_WORDS.untested.words,
    fix: DATASTORE_VERSION_WORDS.untested.fix,
  },
  [InstallationHealthFindingId.ValkeyEvictionPolicy]: {
    title: translationKey("Valkey eviction policy"),
    guide: ONEUPTIME_HEALTH_GUIDES.valkeyEvictionPolicy,
    words: translationKey(
      "{{instance}} uses maxmemory-policy {{policy}} instead of noeviction, so when its memory fills it silently evicts OneUptime's locks, counts and caches.",
    ),
    fix: translationKey(
      "Set maxmemory-policy noeviction in your Valkey configuration so locks and counts are never evicted.",
    ),
  },
  [InstallationHealthFindingId.ValkeyMemory]: {
    title: translationKey("Valkey memory"),
    guide: ONEUPTIME_HEALTH_GUIDES.valkeyMemory,
    words: translationKey(
      "{{instance}} is using {{percent}}% of its memory limit ({{used}} of {{max}}). When memory fills, writes fail and jobs stop.",
    ),
    fix: translationKey("Give Valkey more memory: raise its maxmemory."),
  },
  [InstallationHealthFindingId.ValkeyEvictions]: {
    title: translationKey("Valkey key evictions"),
    guide: ONEUPTIME_HEALTH_GUIDES.valkeyEvictions,
    words: translationKey(
      "{{instance}} has evicted {{count}} keys, dropping rate-limit counters, distributed locks or cached data.",
    ),
    fix: translationKey(
      "Set maxmemory-policy noeviction and raise Valkey maxmemory so keys are never evicted.",
    ),
  },
  [InstallationHealthFindingId.ValkeyRejectedConnections]: {
    title: translationKey("Valkey rejected connections"),
    guide: ONEUPTIME_HEALTH_GUIDES.valkeyRejectedConnections,
    words: translationKey(
      "{{instance}} rejected {{count}} client connections because it reached its client limit.",
    ),
    fix: translationKey(
      "Raise maxclients in your Valkey configuration, or reduce app and worker replica fan-out.",
    ),
  },
  [InstallationHealthFindingId.ValkeyPersistenceFailed]: {
    title: translationKey("Valkey persistence"),
    guide: ONEUPTIME_HEALTH_GUIDES.valkeyPersistence,
    words: translationKey(
      "{{instance}} failed to save to disk, which can trigger MISCONF errors and block all writes.",
    ),
    fix: translationKey(
      "Check disk space, permissions and memory overcommit on the Valkey host, and read its log for the save error.",
    ),
  },
  /*
   * The Valkey that holds the queues restarted, and came back empty
   * (ValkeyRestart, #12773); INSTALLATION_HEALTH_VALKEY_RESTARTED says it
   * kept them. Never that the schedules stopped: they come back by
   * themselves.
   */
  [InstallationHealthFindingId.ValkeyRestarted]: {
    title: translationKey("Valkey restarted"),
    guide: ONEUPTIME_HEALTH_GUIDES.valkeyRestarted,
    words: translationKey(
      "{{instance}} restarted at {{restartedAt}} and came back empty, so the jobs queued in it then were lost, such as notifications not yet sent, workflow runs and retries. Scheduled jobs came back by themselves.",
    ),
    fix: translationKey(
      "Have Valkey keep its queued jobs across a restart: on Docker Compose, set VALKEY_APPEND_ONLY=yes in config.env and run npm start; on Kubernetes, set valkey.queue.enabled: true for a queue Valkey kept on disk, or valkey.master.persistence.enabled: true, and run helm upgrade. It then writes every change to disk, which takes disk space and a little latency. Read its log for why it restarted.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Set VALKEY_APPEND_ONLY=yes in config.env and run npm start, so Valkey keeps its queued jobs across a restart. It then writes every change to a file in its volume, which takes disk space and a little latency. Read its log (npm run logs -- valkey) for why it restarted.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set valkey.queue.enabled: true for a queue Valkey kept on disk, or valkey.master.persistence.enabled: true, and run helm upgrade, so Valkey keeps its queued jobs across a restart. It then writes every change to a volume, which wants a fast disk and adds a little latency, and its memory limit is set lower. Read the Valkey pod's events and log for why it restarted.",
      ),
      // The quickstart's Valkey reads VALKEY_APPEND_ONLY too, and keeps its file in the valkey volume (#13059).
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set VALKEY_APPEND_ONLY=yes in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d, so Valkey keeps its queued jobs across a restart. It then writes every change to a file in its volume, which takes disk space and a little latency. Read its log (docker compose -f compose.quickstart.yml logs valkey) for why it restarted.",
      ),
    },
  },
  [InstallationHealthFindingId.PostgresConnections]: {
    title: translationKey("PostgreSQL connections"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresConnections,
    words: translationKey(
      "PostgreSQL is using {{active}} of {{max}} connections ({{percent}}%), risking connection refusal under load.",
    ),
    fix: translationKey(
      "Enable PgBouncer (pgbouncer.enabled: true in Helm or --profile pgbouncer in Compose), or raise max_connections and lower DATABASE_MAX_OPEN_CONNECTIONS.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Run PgBouncer: start the pgbouncer profile of docker-compose.scale.yml, with DATABASE_HOST=pgbouncer and DATABASE_PORT=6432 in config.env. Or raise POSTGRES_MAX_CONNECTIONS in config.env.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Enable PgBouncer (pgbouncer.enabled: true in your Helm values), or raise PostgreSQL's max_connections and lower deployment.databaseMaxOpenConnections.",
      ),
      // The quickstart runs no PgBouncer: only PostgreSQL's own limit (#13059).
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Raise POSTGRES_MAX_CONNECTIONS in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  // Waits that last, for a lock that is not advisory (#12780): PostgresFindings.
  [InstallationHealthFindingId.PostgresBlockedQueries]: {
    title: translationKey("PostgreSQL lock waits"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresLockWaits,
    words: translationKey(
      "PostgreSQL queries have waited more than 30 seconds for a lock: {{queries}}, the longest for {{waited}}.",
    ),
    fix: translationKey(
      "Under Lock waits on the PostgreSQL page of OneUptime Health, find the query that holds the lock, and end it with the statement shown there, unless it is running a migration: never end a session that runs a migration, let it finish.",
    ),
  },
  /*
   * A transaction held open, and a table vacuum has not cleaned (#12771):
   * PostgresFindings, which names what holds vacuum back.
   */
  [InstallationHealthFindingId.PostgresLongTransaction]: {
    title: translationKey("PostgreSQL long transactions"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresLongTransactions,
    words: translationKey(
      "A PostgreSQL transaction has been open for {{open}}, so vacuum cannot remove the rows it may still see.",
    ),
    fix: translationKey(
      "Find it in pg_stat_activity by its xact_start, and end it with pg_terminate_backend() unless it is a backup or a OneUptime migration: let those finish.",
    ),
  },
  [InstallationHealthFindingId.PostgresTableBloat]: {
    title: translationKey("PostgreSQL table bloat"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresTableBloat,
    words: translationKey(
      "PostgreSQL table {{table}} holds {{rows}}, more than a fifth of its live rows, and has not been vacuumed for {{since}}.",
    ),
    fix: translationKey(
      "Run VACUUM (VERBOSE, ANALYZE) {{table}} to remove them, and check that autovacuum is on and keeping up.",
    ),
  },
  /*
   * Queries waited for a connection of OneUptime's pool as the check began
   * and as it ended, while PostgreSQL answers (#12767): DatastoreErrors.
   */
  [InstallationHealthFindingId.PostgresPoolExhausted]: {
    title: translationKey("PostgreSQL connection pool"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresConnectionPool,
    words: translationKey(
      "OneUptime's PostgreSQL pool was full as this check began and as it ended: all {{max}} connections this process may open were in use, and a new query waited up to {{waited}} for one.",
    ),
    fix: INSTALLATION_HEALTH_POSTGRES_POOL_FIX.both,
    fixOn: INSTALLATION_HEALTH_POSTGRES_POOL_FIX.byInstallKind,
  },
  [InstallationHealthFindingId.PostgresWraparound]: {
    title: translationKey("PostgreSQL transaction ID age"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresTransactionIdAge,
    words: translationKey(
      "PostgreSQL transaction ID age is at {{percent}}% of the wraparound limit, where PostgreSQL halts all writes.",
    ),
    fix: translationKey(
      "Verify autovacuum is enabled and keeping up, and run VACUUM FREEZE on the oldest tables.",
    ),
  },
  /*
   * PostgreSQL's disk, and a slot nothing uses keeping WAL on it (#12766):
   * PostgresDisk, which words each by what was found.
   */
  [InstallationHealthFindingId.PostgresDisk]: {
    title: translationKey("PostgreSQL disk"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresDisk,
    words: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.usage,
    fix: INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.both,
    fixOn: INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.byInstallKind,
  },
  [InstallationHealthFindingId.PostgresSlotRetainingWal]: {
    title: translationKey("PostgreSQL replication slot"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresReplicationSlot,
    words: INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_WORDS,
    fix: INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX,
  },
  [InstallationHealthFindingId.PostgresReadReplica]: {
    title: translationKey("PostgreSQL read replica"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresReadReplica,
    words: translationKey(
      "The PostgreSQL read replica is unreachable, so read traffic is falling back to the primary database.",
    ),
    fix: translationKey(
      "Check DATABASE_READ_REPLICA_HOST, network reachability and the replica's logs.",
    ),
  },
  [InstallationHealthFindingId.PostgresStartupParamsStripped]: {
    title: translationKey("PostgreSQL session settings"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresSessionSettings,
    words: translationKey(
      "An external connection pooler stripped PostgreSQL startup settings such as lock_timeout or jit=off, leaving queries without safety timeouts.",
    ),
    fix: translationKey(
      "Set lock_timeout and jit = off via ALTER ROLE or ALTER DATABASE, or add options to PgBouncer ignore_startup_parameters.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseInsertBackpressure]: {
    title: translationKey("ClickHouse insert backpressure"),
    guide: ONEUPTIME_HEALTH_GUIDES.clickhouseInsertBackpressure,
    words: translationKey(
      "ClickHouse is refusing telemetry inserts, so ingestion workers are paused under backpressure.",
    ),
    fix: translationKey(
      "Check the disk under ClickHouse capacity, and the merges running and the insert settings under Mutations and merges, on the ClickHouse page of OneUptime Health.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseFailedMutations]: {
    title: translationKey("ClickHouse mutations"),
    guide: ONEUPTIME_HEALTH_GUIDES.clickhouseMutations,
    words: translationKey(
      "ClickHouse has failed mutations in system.mutations ({{count}}), which can block background merges and retention deletes.",
    ),
    fix: translationKey(
      "Under Mutations and merges on the ClickHouse page of OneUptime Health, read why each mutation failed and fix that, often a full disk. Then kill one that cannot succeed with the statement shown there.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseTooManyParts]: {
    title: translationKey("ClickHouse active parts"),
    guide: ONEUPTIME_HEALTH_GUIDES.clickhouseActiveParts,
    words: translationKey(
      "ClickHouse partition {{partition}} in {{table}} has {{parts}} active parts. ClickHouse rejects inserts at 300 parts.",
    ),
    fix: translationKey(
      "Enable telemetry batching or fan-in writes, or give ClickHouse more CPU and disk I/O for merges.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseReplicasReadOnly]: {
    title: translationKey("ClickHouse read-only tables"),
    guide: INSTALLATION_HEALTH_GUIDES.clickhouseRefusesTelemetry,
    words: translationKey(
      "{{readOnly}} ({{tables}}). ClickHouse refuses every insert into a read-only table, so that telemetry is not saved.",
    ),
    fix: translationKey(
      "Free ClickHouse's disk if it is full, and check that Keeper is running: on a single server it runs inside ClickHouse. Then run SYSTEM RESTART REPLICA on each read-only table in clickhouse-client (SELECT database, table FROM system.replicas WHERE is_readonly lists them). If ClickHouse says a table's metadata in Keeper is lost, run SYSTEM RESTORE REPLICA on it.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseKeeperUnreachable]: {
    title: translationKey("ClickHouse Keeper"),
    guide: INSTALLATION_HEALTH_GUIDES.clickhouseRefusesTelemetry,
    words: translationKey(
      "ClickHouse cannot reach Keeper, so its tables turn read-only and it refuses every telemetry insert.",
    ),
    fix: translationKey(
      "Check that Keeper is running and has room on its disk: on a single server it runs inside ClickHouse and keeps its log on ClickHouse's disk. Read ClickHouse's log for the Keeper error.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseDistributionQueue]: {
    title: translationKey("ClickHouse distributed inserts"),
    guide: INSTALLATION_HEALTH_GUIDES.clickhouseRefusesTelemetry,
    words: translationKey(
      "ClickHouse holds {{files}} of telemetry for {{table}} that it could not pass on to its shards, after {{errors}} failed tries. That telemetry is not saved until they go through.",
    ),
    fix: translationKey(
      "Read last_exception in system.distribution_queue for the reason, and fix what it names: a shard that is down, a read-only table, a full disk. ClickHouse then sends the files by itself; SYSTEM FLUSH DISTRIBUTED on the table sends them at once.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseInsertsRefused]: {
    title: translationKey("ClickHouse refused inserts"),
    guide: INSTALLATION_HEALTH_GUIDES.clickhouseRefusesTelemetry,
    words: translationKey(
      "ClickHouse refused inserts into {{tables}}: {{error}}, most recently at {{time}}. That telemetry was not saved.",
    ),
    fix: translationKey(
      "Read ClickHouse's log for the error, and fix what it names.",
    ),
  },
  [InstallationHealthFindingId.RetentionNotApplied]: {
    title: translationKey("Telemetry past its retention"),
    guide: INSTALLATION_HEALTH_GUIDES.clickhouseRetention,
    words: translationKey(
      "ClickHouse still keeps {{bytes}} of telemetry it should have deleted at least two days ago, in these tables and partitions: {{tables}}. Its disk fills faster than the retention settings allow.",
    ),
    fix: translationKey(
      "ClickHouse deletes expired telemetry in its background merges, which a nearly full disk or a failed mutation stops: fix those first. Then have ClickHouse apply the retention to each partition past it, oldest first, in clickhouse-client, and follow that in system.mutations: {{materialize}}. To free the room at once, drop the partition instead: {{drop}}.",
    ),
  },
  [InstallationHealthFindingId.MigrationFailed]: {
    title: translationKey("Database migrations"),
    guide: INSTALLATION_HEALTH_GUIDES.runMigrationsAgain,
    words: translationKey(
      "The database migration {{name}} failed on {{time}}: {{reason}}",
    ),
    fix: translationKey(
      "Fix what the error names, then restart OneUptime so the migration runs again.",
    ),
    // On Kubernetes the chart's migrate Job runs them, not a restart (MigrateJob, #12889).
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Fix what the error names, then restart OneUptime so the migration runs again: npm stop, then npm start. The app's log: npm run logs -- app.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Fix what the error names, then run the migrate Job again (restarting pods does not): kubectl delete job -n {{namespace}} -l app={{release}}-migrate, then helm upgrade {{release}} oneuptime/oneuptime -n {{namespace}} --version {{chartVersion}} --reset-then-reuse-values. Under Argo CD, delete the Job and sync. Its log: kubectl logs -n {{namespace}} -l app={{release}}-migrate --prefix --tail=-1.",
      ),
      // The quickstart's app runs them when it starts, as on Docker Compose (#13059).
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Fix what the error names, then restart OneUptime so the migration runs again: docker compose -f compose.quickstart.yml restart app. The app's log: docker compose -f compose.quickstart.yml logs app.",
      ),
    },
  },
  [InstallationHealthFindingId.MigrationsPending]: {
    title: translationKey("Database migrations"),
    guide: INSTALLATION_HEALTH_GUIDES.runMigrationsAgain,
    words: translationKey(
      "Database migrations are still running: {{count}} left. They run while OneUptime starts.",
    ),
    fix: translationKey(
      "Wait a few minutes. If they do not finish, restart OneUptime and read the app's log.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Wait a few minutes. If they do not finish, read the app's log with npm run logs -- app, then restart OneUptime: npm stop, then npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Wait a few minutes: the migrate Job runs them. If they do not finish, read its log with kubectl logs -n {{namespace}} -l app={{release}}-migrate --prefix --tail=-1, then run it again (restarting pods does not): kubectl delete job -n {{namespace}} -l app={{release}}-migrate, then helm upgrade {{release}} oneuptime/oneuptime -n {{namespace}} --version {{chartVersion}} --reset-then-reuse-values. Under Argo CD, delete the Job and sync.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Wait a few minutes. If they do not finish, read the app's log with docker compose -f compose.quickstart.yml logs app, then restart OneUptime: docker compose -f compose.quickstart.yml restart app.",
      ),
    },
  },
  [InstallationHealthFindingId.UpgradeStuck]: {
    title: translationKey("Upgrade"),
    guide: INSTALLATION_HEALTH_GUIDES.runMigrationsAgain,
    words: translationKey(
      "The upgrade to {{target}} stopped: its database migration {{name}} failed on {{time}}, so OneUptime still runs {{current}}. The error: {{reason}}",
    ),
    fix: translationKey(
      "Fix what the error names, then run the upgrade again: on Kubernetes, delete the failed migrate Job and run helm upgrade; on Docker Compose, run npm run update.",
    ),
    // The quickstart's own update, in UpgradeHealth's words (#13059).
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]:
        INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.quickstart,
    },
  },
  [InstallationHealthFindingId.UpgradeInProgress]: {
    title: translationKey("Upgrade"),
    guide: INSTALLATION_HEALTH_GUIDES.upgrading,
    words: translationKey(
      "Upgrading to {{target}}: migration {{index}} of {{total}} ({{name}}) has run for {{elapsed}}. OneUptime keeps serving on {{current}} until it finishes.",
    ),
    fix: translationKey(
      "Nothing to do while it runs: OneUptime moves to {{target}} once its migrations are applied. Follow it under Database migrations on the Migrations page.",
    ),
  },
  [InstallationHealthFindingId.ClickhouseSchemaDrift]: {
    title: translationKey("ClickHouse schema"),
    guide: ONEUPTIME_HEALTH_GUIDES.clickhouseSchema,
    words: translationKey(
      "ClickHouse's {{table}}.{{column}} is {{actual}}, where the model of {{version}} has {{expected}}. The ClickHouse schema sync adds what is missing but never changes a column's type, so it stays so until a data migration changes it.",
    ),
    fix: translationKey(
      "No data migration of {{version}} is left to change it. Open an issue on OneUptime's GitHub with what the Migrations page lists under Database migrations: changing a ClickHouse column, or rebuilding a view, is a data migration's job.",
    ),
  },
  [InstallationHealthFindingId.StartupMigrationFailed]: {
    title: translationKey("Startup migration"),
    guide: ONEUPTIME_HEALTH_GUIDES.startupMigration,
    words: translationKey(
      "The startup migration {{name}} failed on {{time}}, so what it applies from the environment did not apply. The error: {{reason}}",
    ),
    fix: translationKey(
      "Fix what the error names, in config.env on Docker Compose or in your values on Kubernetes for a setting, then start OneUptime again: it runs its startup migrations each time it starts.",
    ),
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Fix what the error names, in .env beside compose.quickstart.yml for a setting, then run docker compose -f compose.quickstart.yml up -d, or docker compose -f compose.quickstart.yml restart app if no setting changed: OneUptime runs its startup migrations each time it starts.",
      ),
    },
  },
  [InstallationHealthFindingId.DatabaseNewerThanApp]: {
    title: translationKey("Database migrations"),
    guide: INSTALLATION_HEALTH_GUIDES.upgrading,
    words: translationKey(
      "The database was migrated by a newer version of OneUptime than this one: it has {{migrations}} this version does not know.",
    ),
    fix: translationKey(
      "If you rolled back on purpose and the release notes say that rollback is safe, or an upgrade is replacing this server, nothing needs doing. Otherwise run the newer version again (APP_TAG in config.env and npm run update, or image.tag in your Helm values and helm upgrade), or restore the backup taken before the upgrade: this version may fail where the newer one changed the database.",
    ),
    /*
     * On the quickstart APP_TAG is a channel, and the release is the one
     * compose.quickstart.yml names: its update downloads it again (#13059).
     */
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "If you rolled back on purpose and the release notes say that rollback is safe, or an upgrade is replacing this server, nothing needs doing. Otherwise run the newer version again: set APP_TAG in .env beside compose.quickstart.yml back to its channel (release, or enterprise-release) if it names an older version, then download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d. Or restore the backup taken before the upgrade: this version may fail where the newer one changed the database.",
      ),
    },
  },
  [InstallationHealthFindingId.ClickhouseDisk]: {
    title: translationKey("ClickHouse disk"),
    guide: ONEUPTIME_HEALTH_GUIDES.clickhouseDisk,
    words: translationKey(
      "ClickHouse's disk {{disk}} has {{free}} free of {{total}}. When it fills, ClickHouse stops saving telemetry.",
    ),
    fix: translationKey(
      "On Docker Compose, run npm run cleanup on the server first: it removes the images of earlier OneUptime releases that no container uses, and Docker usually keeps its images on ClickHouse's disk. If that frees too little, or on Kubernetes, give the disk more space, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.",
    ),
    // Docker Compose and Kubernetes read INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX (clickhouseDiskFix).
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]:
        INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerComposeQuickstart,
    },
  },
  [InstallationHealthFindingId.ClickhouseDiskForecast]: {
    title: translationKey("ClickHouse disk"),
    guide: INSTALLATION_HEALTH_GUIDES.clickhouseDiskForecast,
    words: translationKey(
      "ClickHouse's disk {{disk}} fills in about {{days}}, around {{date}}, at {{rate}} a day: it has {{free}} free of {{total}}. When it fills, ClickHouse stops saving telemetry.",
    ),
    fix: translationKey(
      "Give the disk more space, or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.",
    ),
  },
  [InstallationHealthFindingId.QueueBacklog]: {
    title: translationKey("Background jobs"),
    guide: INSTALLATION_HEALTH_GUIDES.queueWorkers,
    words: translationKey(
      "{{count}} jobs are waiting in the {{queue}} queue, so the workers are behind.",
    ),
    fix: translationKey(
      "Give the workers more memory and CPU, and read the app's log for jobs that keep failing.",
    ),
  },
  [InstallationHealthFindingId.EarlierReleaseJobsNotRead]: {
    title: translationKey("Jobs queued before the update"),
    guide: INSTALLATION_HEALTH_GUIDES.upgrading,
    words: translationKey(
      "OneUptime was updated on {{time}} from a release that kept its queued jobs in Valkey, and this release has not read them. Workflow runs, telemetry and messages that were still queued then are missing. What was left to do for new incidents, alerts, episodes and maintenance events, such as paging, it does by itself.",
    ),
    fix: translationKey(
      "If no jobs were queued when you updated, nothing is missing, and this goes away three days after the update. Otherwise, if that Valkey still runs, set VALKEY_HOST to it and start OneUptime again: it goes on with the workflow runs and telemetry it finds there.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "If npm run update said that OneUptime had no queued jobs left to do, nothing is missing, and this goes away three days after the update. Otherwise, if that Valkey still runs or config.env has VALKEY_APPEND_ONLY=yes, add ha to COMPOSE_PROFILES and set VALKEY_HOST=valkey in config.env, then run npm start: OneUptime goes on with the workflow runs and telemetry it finds there.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "If no jobs were queued when you ran helm upgrade, nothing is missing, and this goes away three days after the update. Otherwise they were in the queue Valkey, which this release does not use, or in a Valkey that has restarted since: run again the workflows that did not finish then.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set VALKEY_HOST=valkey in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d valkey app: while the Valkey of the release before still runs, OneUptime goes on with the workflow runs and telemetry it finds there. You can take the setting out again afterwards. If no jobs were queued when you updated, nothing is missing, and this goes away three days after the update.",
      ),
    },
  },
  /*
   * A queue whose jobs keep failing (#12932). These are the words for one
   * queue; those for several are QueueJobFailuresHealth's.
   */
  [InstallationHealthFindingId.BackgroundJobsFailing]: {
    title: translationKey("Background jobs"),
    guide: INSTALLATION_HEALTH_GUIDES.backgroundJobsFailing,
    words: INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS.one,
    fix: translationKey(
      'Read why the jobs fail under Background jobs that failed on the Background Queues page of OneUptime Health, or in the log of the servers that work the queues, where each failure is logged as "Queue job failed". Fix what the error names, such as a mail server or a webhook that refuses OneUptime.',
    ),
  },
  /*
   * Audit log entries ClickHouse did not store (#12933): the failed jobs
   * the audit log's queue keeps, each with one entry or more, so "at
   * least" (INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES).
   */
  [InstallationHealthFindingId.AuditLogEntriesNotStored]: {
    title: translationKey("Audit log"),
    guide: ONEUPTIME_HEALTH_GUIDES.auditLogEntriesNotStored,
    words: translationKey(
      "At least {{entries}} could not be stored in ClickHouse. Each is kept until it is retried or discarded.",
    ),
    fix: translationKey(
      "Once ClickHouse accepts inserts, retry them on the first page of OneUptime Health.",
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
    guide: INSTALLATION_HEALTH_GUIDES.queueWorkers,
    words: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS.other,
    fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.unknown,
    // The standalone quickstart's own (#13059): its app works every queue.
    fixOn: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX_ON,
  },
  [InstallationHealthFindingId.ScheduledJobsOverdue]: {
    title: translationKey("Scheduled jobs"),
    guide: INSTALLATION_HEALTH_GUIDES.queueWorkers,
    words: translationKey(
      "The {{queue}} queue has {{jobs}} due more than five minutes ago, so no server is taking its jobs.",
    ),
    fix: translationKey(
      'Restart the servers that work the queues, the app or the worker containers or pods, and read their log for "Queue worker error".',
    ),
  },
  /*
   * Scheduled jobs that do not run, keep failing, or are skipped (#12929).
   * These are the words for one job; those for several are
   * ScheduledJobsHealth's.
   */
  [InstallationHealthFindingId.ScheduledJobNotRunning]: {
    title: translationKey("Scheduled jobs"),
    guide: INSTALLATION_HEALTH_GUIDES.scheduledJobs,
    words: INSTALLATION_HEALTH_SCHEDULED_JOB_NOT_RUNNING_WORDS.one,
    fix: translationKey(
      "Restart the servers that work the queues, the app or the worker containers or pods: each puts the schedules back as it starts. If a job still does not run, read their log for its name.",
    ),
  },
  [InstallationHealthFindingId.ScheduledJobFailing]: {
    title: translationKey("Scheduled jobs"),
    guide: INSTALLATION_HEALTH_GUIDES.scheduledJobs,
    words: INSTALLATION_HEALTH_SCHEDULED_JOB_FAILING_WORDS.one,
    fix: translationKey(
      "Read the log of the servers that work the queues for the job's name: each failed run logs its error. Fix what the error names, and the job's next run tries again.",
    ),
  },
  [InstallationHealthFindingId.ScheduledJobSkipped]: {
    title: translationKey("Scheduled jobs"),
    guide: INSTALLATION_HEALTH_GUIDES.scheduledJobs,
    words: INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS.one,
    fix: INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS.fix,
  },
  /*
   * OneUptime's own checks that have not run lately (#12927): master
   * admins' alerts, and the capacity emails. Only the capacity check late
   * is worded on its own (INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS).
   */
  [InstallationHealthFindingId.OwnChecksNotRunning]: {
    title: translationKey("OneUptime's own checks"),
    guide: INSTALLATION_HEALTH_GUIDES.queueWorkers,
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
    guide: INSTALLATION_HEALTH_GUIDES.selfHeartbeat,
    guideOn: {
      [ServerInstallKind.DockerCompose]:
        INSTALLATION_HEALTH_GUIDES.selfHeartbeat,
      [ServerInstallKind.Kubernetes]:
        INSTALLATION_HEALTH_GUIDES.selfHeartbeatOnKubernetes,
    },
    words: translationKey(
      "The heartbeat URL did not answer at {{time}}, so whoever watches this server from outside does not hear from it.",
    ),
    fix: translationKey(
      "Check that SELF_HEARTBEAT_URL in config.env, or selfMonitoring.heartbeatUrl in the Helm chart's values, is your Incoming Request monitor's URL, and that this server can reach it.",
    ),
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Check that SELF_HEARTBEAT_URL in .env beside compose.quickstart.yml is your Incoming Request monitor's URL, and that this server can reach it.",
      ),
    },
  },
  /*
   * What the scheduled doctor saw (#12820, HostChecks): its own words, in
   * English, as {{findings}}, and its own fix, which these stand in for
   * when it gave none.
   */
  [InstallationHealthFindingId.HostCheck]: {
    title: HOST_CHECKS_TITLES[HostChecksSource.Host],
    guide: ONEUPTIME_HEALTH_GUIDES.seenFromTheHostOrTheCluster,
    words: translationKey("On the server, npm run doctor found: {{findings}}"),
    fix: translationKey(
      "Run npm run doctor on the server: it says what to do about each finding.",
    ),
  },
  [InstallationHealthFindingId.ClusterCheck]: {
    title: HOST_CHECKS_TITLES[HostChecksSource.Cluster],
    guide: ONEUPTIME_HEALTH_GUIDES.seenFromTheHostOrTheCluster,
    words: translationKey("In the cluster, diagnose.sh found: {{findings}}"),
    fix: translationKey(
      "Run diagnose.sh against the cluster: it says what to do about each finding.",
    ),
  },
  [InstallationHealthFindingId.HostChecksOverdue]: {
    title: HOST_CHECKS_TITLES[HostChecksSource.Host],
    guide: ONEUPTIME_HEALTH_GUIDES.scheduledDoctorStopped,
    words: translationKey(
      "npm run doctor runs on the server every {{every}}, but has not reported since {{time}}, so what only the server sees is not checked: its containers, its disk and the certificate people get.",
    ),
    fix: translationKey(
      "On the server, run npm run doctor -- --report: it says why it cannot report. Then run npm start, which puts its schedule back, or set DOCTOR_SCHEDULE=off in config.env and run npm start to stop it.",
    ),
  },
  [InstallationHealthFindingId.ClusterChecksOverdue]: {
    title: HOST_CHECKS_TITLES[HostChecksSource.Cluster],
    guide: ONEUPTIME_HEALTH_GUIDES.scheduledDoctorStopped,
    words: translationKey(
      "The Helm chart's doctor CronJob runs every {{every}}, but has not reported since {{time}}, so what only the cluster sees is not checked: OneUptime's pods, its Jobs and its volumes.",
    ),
    fix: translationKey(
      "Read its last runs: kubectl get jobs -l app.kubernetes.io/component=doctor, then kubectl logs job/<job>. To stop it, set doctor.schedule.enabled to false in your Helm values and run helm upgrade.",
    ),
  },
  /*
   * The server's own processes (#12763). These are the words when nothing
   * more is known; ProcessHealth words each finding for how the process
   * ended (PROCESS_RESTARTING_WORDS) and gives the fix for the install.
   */
  [InstallationHealthFindingId.ProcessRestarting]: {
    title: translationKey("Process restarts"),
    guide: INSTALLATION_HEALTH_GUIDES.processes,
    words: PROCESS_RESTARTING_WORDS.unclean,
    fix: PROCESS_RESTARTING_FIX,
  },
  [InstallationHealthFindingId.ProcessHeapPressure]: {
    title: translationKey("Process memory"),
    guide: INSTALLATION_HEALTH_GUIDES.processes,
    words: PROCESS_HEAP_PRESSURE_WORDS,
    fix: PROCESS_MEMORY_FIX,
  },
  [InstallationHealthFindingId.ProcessEventLoopBlocked]: {
    title: translationKey("Process event loop"),
    guide: INSTALLATION_HEALTH_GUIDES.processes,
    words: PROCESS_EVENT_LOOP_BLOCKED_WORDS,
    fix: PROCESS_EVENT_LOOP_BLOCKED_FIX,
  },
  /*
   * The processes' fixes for both installs, and the standalone
   * quickstart's own (#13059, ProcessHealth).
   */
  [InstallationHealthFindingId.ProcessRoleMissing]: {
    title: translationKey("Missing processes"),
    guide: INSTALLATION_HEALTH_GUIDES.processes,
    words: PROCESS_ROLE_MISSING_WORDS,
    fix: PROCESS_ROLE_MISSING_FIX,
    fixOn: PROCESS_ROLE_MISSING_FIX_ON,
  },
  [InstallationHealthFindingId.ProcessMixedVersions]: {
    title: translationKey("Mixed versions"),
    guide: INSTALLATION_HEALTH_GUIDES.versions,
    words: PROCESS_MIXED_VERSIONS_WORDS,
    fix: PROCESS_MIXED_VERSIONS_FIXES.unknown,
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]:
        PROCESS_MIXED_VERSIONS_FIXES.quickstart,
    },
  },
  [InstallationHealthFindingId.ProcessSettingsDiffer]: {
    title: translationKey("Settings differ between pods"),
    guide: INSTALLATION_HEALTH_GUIDES.versions,
    words: PROCESS_SETTINGS_DIFFER_WORDS,
    fix: PROCESS_SETTINGS_DIFFER_FIXES.unknown,
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]:
        PROCESS_SETTINGS_DIFFER_FIXES.quickstart,
    },
  },
  /*
   * A global probe on another release (#12772). ComponentVersions words
   * each finding - its replicas too, when they differ - and gives the fix
   * for the install.
   */
  [InstallationHealthFindingId.GlobalProbeRelease]: {
    title: translationKey("Global probe release"),
    guide: INSTALLATION_HEALTH_GUIDES.versions,
    words: GLOBAL_PROBE_RELEASE_WORDS.differs,
    fix: GLOBAL_PROBE_RELEASE_FIXES.unknown,
    // The standalone quickstart's own (#13059): its update pulls probe-1 again.
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]:
        GLOBAL_PROBE_RELEASE_FIXES.quickstart,
    },
  },
  /*
   * A loss recorded before the reasons were kept. One whose reason is known
   * says it, with its own fix (TELEMETRY_LOST_WORDS).
   */
  [InstallationHealthFindingId.TelemetryLost]: {
    title: translationKey("Lost telemetry"),
    guide: RECEIVING_HISTORY_GUIDE,
    words: translationKey(
      "OneUptime accepted telemetry between {{from}} and {{to}} and lost it before it was stored.",
    ),
    fix: translationKey(
      "Read the other findings here and the app's log from that time for the reason.",
    ),
  },
  /*
   * One time that ended. Several, and one going on now, are said by
   * NOT_RECEIVING_WORDS.
   */
  [InstallationHealthFindingId.NotReceiving]: {
    title: translationKey("Not receiving"),
    guide: RECEIVING_HISTORY_GUIDE,
    words: translationKey(
      "OneUptime was not receiving data from {{from}} to {{to}}, for {{duration}}: no process could take it in and store it, as during a restart or an upgrade.",
    ),
    fix: translationKey(
      "Nothing needs to change if it was a restart or an upgrade. Otherwise read the app's log and the datastores' logs from that time.",
    ),
  },
  [InstallationHealthFindingId.ReceivingUnchecked]: {
    title: translationKey("Downtime and lost telemetry"),
    guide: RECEIVING_HISTORY_GUIDE,
    words: translationKey(
      "OneUptime could not read its record of when it was not receiving and when it lost telemetry, so neither was checked.",
    ),
    fix: translationKey(
      "Read the app's log for the AdminHealth error, then check again.",
    ),
  },
  [InstallationHealthFindingId.TelemetryRefusedAll]: {
    title: translationKey("Telemetry refused"),
    guide: ONEUPTIME_HEALTH_GUIDES.telemetryRefused,
    words: translationKey(
      "OneUptime is refusing every project's logs, traces, metrics and other telemetry: {{instance}} is using {{percent}}% of its memory, and OneUptime refuses telemetry from {{limit}}% (TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT). Senders are told to retry later, so their telemetry arrives late, or never once a sender gives up. Monitors keep checking.",
    ),
    fix: translationKey(
      "Give {{instance}} more memory: raise VALKEY_MAX_MEMORY in config.env on Docker Compose, valkey.master.resources.limits.memory on Kubernetes (valkey.queue.master.resources.limits.memory for a separate queue Valkey), or the maxmemory of an external Valkey. Then find why the queue holds so much: workers that are behind, or ClickHouse refusing what they store.",
    ),
    // The quickstart's app works the queues itself: it runs no workers (#13059).
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Give {{instance}} more memory: raise VALKEY_MAX_MEMORY in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d, or raise the maxmemory of an external Valkey. Then find why the queue holds so much: the app, which works the queues, being behind, or ClickHouse refusing what it stores.",
      ),
    },
  },
  // One a refused project's signal, naming the project and the signal.
  [InstallationHealthFindingId.TelemetryRefusedProject]: {
    title: translationKey("A project's telemetry refused"),
    guide: ONEUPTIME_HEALTH_GUIDES.telemetryRefused,
    words: translationKey(
      "OneUptime is refusing telemetry from {{project}}: about {{batches}} wait in the telemetry queue, more than the {{limit}} a project may have waiting of one kind (TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT). Only that kind is refused: its senders are told to retry later, and every other project is taken as before.",
    ),
    fix: translationKey(
      "Find out why {{project}} sends so much, and set its budgets on its Ingestion Budgets page, which shows what was refused in the past day. If every project's telemetry waits long, the workers are behind: give them more CPU and memory, or more replicas. To let a project have more waiting, raise TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT in config.env, or telemetry.projectQueueLimit on Kubernetes.",
    ),
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Find out why {{project}} sends so much, and set its budgets on its Ingestion Budgets page, which shows what was refused in the past day. If every project's telemetry waits long, the app, which works the queues, is behind: give its server more CPU and memory. To let a project have more waiting, raise TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthFindingId.TelemetryRefusedMoreProjects]: {
    title: translationKey("A project's telemetry refused"),
    guide: ONEUPTIME_HEALTH_GUIDES.telemetryRefused,
    words: translationKey(
      "OneUptime is also refusing telemetry from {{projects}}, each because too much of one kind of its telemetry waits in the telemetry queue.",
    ),
    fix: translationKey(
      "Find each in Projects: its Ingestion Budgets page shows what was refused in the past day.",
    ),
  },
  [InstallationHealthFindingId.TelemetryRefusedUnchecked]: {
    title: translationKey("Telemetry refusals"),
    guide: ONEUPTIME_HEALTH_GUIDES.checksThatCouldNotRun,
    words: translationKey(
      "OneUptime could not read whether it is refusing any project's telemetry, so that was not checked.",
    ),
    fix: translationKey(
      "Read the app's log for the AdminHealth error, then check again.",
    ),
  },
  /*
   * Every project's refused on the hosts whose processes' telemetry buffer
   * on disk is nearly full (#15526): how full the fullest is, the share it
   * refuses from and the share under which it takes telemetry again.
   */
  [InstallationHealthFindingId.TelemetryRefusedBuffer]: {
    title: translationKey("Telemetry refused"),
    guide: ONEUPTIME_HEALTH_GUIDES.telemetryBufferNearlyFull,
    words: translationKey(
      "OneUptime is refusing every project's logs, traces, metrics and other telemetry on {{hosts}}: the buffer on disk there, where telemetry waits to be stored in ClickHouse, is {{percent}}% full, and OneUptime refuses telemetry from {{limit}}% until it is under {{release}}% again. Senders are told to retry later, so their telemetry arrives late, or never once a sender gives up. Monitors keep checking.",
    ),
    fix: translationKey(
      "Find why ClickHouse stores telemetry more slowly than it arrives: check the disk under ClickHouse capacity, and the merges running and the insert settings under Mutations and merges, on the ClickHouse page of OneUptime Health. To let the buffer hold more meanwhile, raise TELEMETRY_FANIN_MAX_PENDING_BYTES in config.env on Docker Compose, or app.telemetryFanInMaxPendingBytes on Kubernetes.",
    ),
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Find why ClickHouse stores telemetry more slowly than it arrives: check the disk under ClickHouse capacity, and the merges running and the insert settings under Mutations and merges, on the ClickHouse page of OneUptime Health. To let the buffer hold more meanwhile, raise TELEMETRY_FANIN_MAX_PENDING_BYTES in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  // One a project holding most of a half-full buffer, naming its share.
  [InstallationHealthFindingId.TelemetryRefusedBufferProject]: {
    title: translationKey("A project's telemetry refused"),
    guide: ONEUPTIME_HEALTH_GUIDES.telemetryBufferNearlyFull,
    words: translationKey(
      "OneUptime is refusing telemetry from {{project}}: it holds {{share}}% of the telemetry waiting in a buffer on disk to be stored in ClickHouse, and once that buffer is half full, OneUptime refuses a project that holds {{limit}}% of it or more. Its senders are told to retry later, and every other project is taken as before.",
    ),
    fix: translationKey(
      "Find out why {{project}} sends so much, and set its budgets on its Ingestion Budgets page, which shows what was refused in the past day. The buffer fills while ClickHouse stores telemetry more slowly than it arrives: check the disk under ClickHouse capacity, and the merges running under Mutations and merges, on the ClickHouse page of OneUptime Health.",
    ),
  },
  [InstallationHealthFindingId.TelemetryRefusedBufferMoreProjects]: {
    title: translationKey("A project's telemetry refused"),
    guide: ONEUPTIME_HEALTH_GUIDES.telemetryBufferNearlyFull,
    words: translationKey(
      "OneUptime is also refusing telemetry from {{projects}}, each because it holds most of the telemetry waiting in a buffer on disk to be stored in ClickHouse.",
    ),
    fix: translationKey(
      "Find each in Projects: its Ingestion Budgets page shows what was refused in the past day.",
    ),
  },
  // Its words say the app's clock is ahead; CLOCK_SKEW_BEHIND_WORDS, behind.
  [InstallationHealthFindingId.ClockSkew]: {
    title: translationKey("Clocks disagree"),
    guide: ONEUPTIME_HEALTH_GUIDES.clocks,
    words: translationKey(
      "The clock of the OneUptime app that checked is {{amount}} ahead of {{datastore}}'s. OneUptime compares the times both write, so monitors and probes can look late or offline, and charts and monitors can miss data.",
    ),
    fix: translationKey(
      "Turn on time sync, with chrony or systemd-timesyncd, on the host that runs OneUptime on Docker Compose or on every node on Kubernetes, and on {{datastore}}'s host if it runs elsewhere.",
    ),
  },
  [InstallationHealthFindingId.ClockSkewUnchecked]: {
    title: translationKey("Clock comparison"),
    guide: ONEUPTIME_HEALTH_GUIDES.checksThatCouldNotRun,
    words: translationKey(
      "OneUptime could not read the clocks of its datastores, so it could not check that they agree with its own.",
    ),
    fix: translationKey(
      "Read the app's log for the AdminHealth error, then check again.",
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
    guide: INSTALLATION_HEALTH_GUIDES.probeBehind,
    words: translationKey(
      "{{probe}} is behind: since {{time}}, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
    ),
    fix: translationKey(
      "Give the probe more CPU and memory, or let it check more monitors at once: raise its monitoringWorkers in the Helm values. On Docker Compose, raise GLOBAL_PROBE_1_MONITORING_WORKERS in config.env if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_MONITORING_WORKERS if GLOBAL_PROBE_2_NAME is.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Give the probe more CPU and memory, or let it check more monitors at once: raise GLOBAL_PROBE_1_MONITORING_WORKERS in config.env if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_MONITORING_WORKERS if GLOBAL_PROBE_2_NAME is.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Give the probe more CPU and memory, or let it check more monitors at once: raise its monitoringWorkers in the Helm values.",
      ),
      // The quickstart runs one global probe, probe-1 (#13059).
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Give the probe more CPU and memory, or let it check more monitors at once: raise GLOBAL_PROBE_1_MONITORING_WORKERS in .env beside compose.quickstart.yml if GLOBAL_PROBE_1_NAME is the probe's name, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthFindingId.GlobalProbeDevicesBehind]: {
    title: translationKey("Global probes"),
    guide: INSTALLATION_HEALTH_GUIDES.probeBehind,
    words: translationKey(
      "{{probe}} is behind on its network devices: since {{time}}, they have waited more than a minute past their poll time, so they are polled less often than set.",
    ),
    fix: translationKey(
      "Let the probe poll more devices at once, and give it the CPU to match: raise its networkDevicePollConcurrency in the Helm values. On Docker Compose, raise GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY if GLOBAL_PROBE_2_NAME is.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Let the probe poll more devices at once, and give it the CPU to match: raise GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY if GLOBAL_PROBE_2_NAME is.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Let the probe poll more devices at once, and give it the CPU to match: raise its networkDevicePollConcurrency in the Helm values.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Let the probe poll more devices at once, and give it the CPU to match: raise GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in .env beside compose.quickstart.yml if GLOBAL_PROBE_1_NAME is the probe's name, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  /*
   * A global probe that stopped reporting while another still reports
   * (#12953): these words while it leaves monitors that no other probe
   * checks and monitors checked from fewer probes than set; the others in
   * INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS. One that no
   * monitor uses has INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX.
   */
  [InstallationHealthFindingId.GlobalProbeDisconnected]: {
    title: translationKey("Global probes"),
    guide: ONEUPTIME_HEALTH_GUIDES.globalProbeDisconnected,
    words: translationKey(
      "Global probe {{probe}} has not reported since {{time}}. {{unchecked}}, and {{fewer}}.",
    ),
    fix: translationKey(
      "Start the probe again (its log says why it stopped), or move its monitors to another probe with Move Monitors under Settings > Global Probes, and delete it.",
    ),
  },
  [InstallationHealthFindingId.ProbeWorkRefused]: {
    title: translationKey("Probe scheduling"),
    guide: INSTALLATION_HEALTH_GUIDES.probeBehind,
    words: translationKey(
      "Since {{time}}, most of the probes' requests for work have been answered busy by {{replicas}}, which refused {{probes}} their work: their monitors are checked late, or not at all.",
    ),
    fix: translationKey(
      "Restart the App replicas it names, and look in their log for the Probe alarm lines. If they are only short of slots, raise PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS: /metrics/probe-scheduling shows how each replica hands out probe work.",
    ),
  },
  [InstallationHealthFindingId.ProbeInvertedBatching]: {
    title: translationKey("Probe batching"),
    guide: ONEUPTIME_HEALTH_GUIDES.probeBatching,
    words: translationKey(
      "Probe {{probe}} runs {{workers}} monitoring workers with a fetch limit of {{fetchLimit}}, multiplying monitor claim load on PostgreSQL.",
    ),
    fix: translationKey(
      "Raise PROBE_MONITOR_FETCH_LIMIT (for example 50) and lower PROBE_MONITORING_WORKERS to keep throughput with fewer database queries.",
    ),
  },
  [InstallationHealthFindingId.ProbeIcmpUnavailable]: {
    title: translationKey("Probe ICMP pings"),
    guide: ONEUPTIME_HEALTH_GUIDES.probeIcmp,
    words: translationKey(
      "Probe {{probe}} cannot send native ICMP pings: {{reason}}",
    ),
    fix: translationKey(
      "Grant CAP_NET_RAW or set net.ipv4.ping_group_range on the probe container so ping monitors use native ICMP.",
    ),
  },
  [InstallationHealthFindingId.ProbePlaywrightUnavailable]: {
    title: translationKey("Probe synthetic browser"),
    guide: ONEUPTIME_HEALTH_GUIDES.probeSyntheticBrowser,
    words: translationKey(
      "Probe {{probe}} cannot reliably run synthetic browser checks: {{reason}}",
    ),
    fix: translationKey(
      "Synthetic checks run in the oneuptime/browser-runner container beside the probe: start it, set PROBE_BROWSER_RUNNER_URL on the probe to its address, and read its log if it does not answer. A probe older than 18.8 runs the browsers itself and needs at least 512 MiB of /dev/shm.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Synthetic checks run in the browser-runner container, which npm start starts beside probe-1. Run npm start, and read its log with npm run logs -- browser-runner. A probe you run yourself needs a browser-runner container of its own, at the address in its PROBE_BROWSER_RUNNER_URL.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Synthetic checks run in the browser-runner container of the probe's pod. Keep browserRunner.enabled true under the probe in the Helm values, and read its log with kubectl logs <pod> -c browser-runner. A probe you run yourself needs a browser-runner container of its own, at the address in its PROBE_BROWSER_RUNNER_URL.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Synthetic checks run in the browser-runner container, which compose.quickstart.yml starts beside the probe. If your copy of the file has none, download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml up -d. Read its log with docker compose -f compose.quickstart.yml logs browser-runner.",
      ),
    },
  },
  [InstallationHealthFindingId.ProbeReplicaDegraded]: {
    title: translationKey("Probe replica health"),
    guide: ONEUPTIME_HEALTH_GUIDES.probeReplicaHealth,
    words: translationKey(
      "Probe {{probe}} has degraded replicas experiencing batcher drops, saturated check queues or event-loop stalls.",
    ),
    fix: translationKey(
      "See which of its copies, and what each is short of, under Probe replicas on the Global Probes page of OneUptime Health.",
    ),
  },
  // Its words say the probe's clock is behind; PROBE_CLOCK_SKEW_AHEAD_WORDS, ahead.
  [InstallationHealthFindingId.ProbeClockSkew]: {
    title: translationKey("Probe clock"),
    guide: ONEUPTIME_HEALTH_GUIDES.probeClock,
    words: translationKey(
      "Probe {{probe}}'s clock is {{amount}} behind OneUptime's. One-time codes it makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much.",
    ),
    fix: translationKey("Turn on NTP (chrony, systemd-timesyncd) on its host."),
  },
  /*
   * Its words say it holds the results of public addresses;
   * PROBE_EGRESS_LOST_NOT_HOLDING_WORDS, that it does not.
   */
  [InstallationHealthFindingId.ProbeEgressLost]: {
    title: translationKey("Probe internet access"),
    guide: ONEUPTIME_HEALTH_GUIDES.probeInternetAccess,
    words: translationKey(
      "Probe {{probe}} lost its internet access at {{time}} ({{error}}). Until it is back, it holds the results of failed checks of public addresses, so their monitors keep their status: {{monitors}} so far.",
    ),
    fix: translationKey(
      "Restore the probe's way out to the internet: its firewall rules, proxy (HTTP_PROXY, HTTPS_PROXY), DNS resolver and NAT gateway. Its checks of private addresses are still judged.",
    ),
  },
  [InstallationHealthFindingId.ProbeDisagreement]: {
    title: translationKey("Probe agreement"),
    guide: ONEUPTIME_HEALTH_GUIDES.probeAgreement,
    words: translationKey(
      "Probe {{probe}} failed {{percent}}% of its checks of {{monitors}} in the last 10 minutes while other probes saw the same monitors up.",
    ),
    fix: translationKey(
      "Compare what this probe can reach with what the other probes can: its firewall rules, proxy, DNS resolver and routes to those monitors' addresses.",
    ),
  },
  /*
   * A global Runner that has not heartbeated (#12963), while no other one
   * does; while another does, INSTALLATION_HEALTH_GLOBAL_RUNNER_SILENT_WITH_
   * OTHERS_WORDS. Named as a probe is: the install's own is called "Global
   * Runner". The fix is for one a master admin added; the install's own has
   * INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX.
   */
  [InstallationHealthFindingId.GlobalRunnerSilent]: {
    title: translationKey("Global Runners"),
    guide: INSTALLATION_HEALTH_GUIDES.globalRunners,
    words: translationKey(
      "{{runner}} has not heartbeated since {{time}}: runbook steps that use global Runners wait and then fail.",
    ),
    fix: translationKey(
      "Start the Runner's container again on its host, and read its log for the reason. If the Runner is gone for good, delete it on the Global Runners page.",
    ),
  },
  /*
   * TRUSTED_PROXY_HOPS has OneUptime read each visitor's address from what
   * the proxy in front writes, which is the visitor's own only while that
   * proxy is the only way in. So the fix makes the proxy the only way in
   * before it names the setting, as the Health page's card does, and on
   * Kubernetes it keeps the address on the way in instead: the chart sets
   * trustedProxyHops itself, and raising it reads what a visitor writes
   * (#12792, Tests/Types/InstallationHealth/ProxyHopsOnlyWayIn.test.ts).
   * Behind an ingress controller, the policy belongs on the controller's
   * own Service: the chart makes the gateway's internal.
   */
  [InstallationHealthFindingId.SharedVisitorAddresses]: {
    title: translationKey("Shared visitor address"),
    guide: ONEUPTIME_HEALTH_GUIDES.sharedVisitorAddress,
    guideOn: {
      [ServerInstallKind.DockerCompose]:
        VISITOR_ADDRESSES_GUIDE_ON_DOCKER_COMPOSE,
      [ServerInstallKind.Kubernetes]:
        ONEUPTIME_HEALTH_GUIDES.sharedVisitorAddress,
    },
    words: translationKey(
      "Multiple users are signing in from the same private proxy address ({{ip}}), which breaks per-client rate limits and IP allowlists.",
    ),
    fix: translationKey(
      "Docker Compose behind a proxy of your own: make the proxy the only way in to OneUptime first (with the proxy on this server, publish OneUptime's ports on 127.0.0.1 only), then set TRUSTED_PROXY_HOPS=2 in config.env. Docker Compose without one: turn IPv6 on for OneUptime's network. Kubernetes: set nginx.service.externalTrafficPolicy: Local in your Helm values, or, behind your own ingress controller, externalTrafficPolicy: Local on the controller's own Service.",
    ),
    fixOn: {
      /*
       * A load balancer that ends the connection itself (DigitalOcean's,
       * Hetzner's, an AWS Classic Load Balancer) is every visitor whatever
       * the hops say; the PROXY protocol hands the ingress each one (#12980).
       */
      [ServerInstallKind.DockerCompose]: translationKey(
        "Behind a proxy of your own, make the proxy the only way in to OneUptime first: with the proxy on this server, publish OneUptime's ports on 127.0.0.1 only. Then set TRUSTED_PROXY_HOPS=2 in config.env, one more for each further proxy such as a CDN, and run npm start. Without a proxy of your own, turn IPv6 on for OneUptime's network instead. Behind a load balancer that ends the connection itself, have it send the PROXY protocol, then set INGRESS_PROXY_PROTOCOL=true and INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES in config.env and run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set nginx.service.externalTrafficPolicy: Local in your Helm values, then run helm upgrade. Behind your own ingress controller, set externalTrafficPolicy: Local on the controller's own Service instead. Behind a load balancer that ends the connection itself, have it send the PROXY protocol, then set nginx.proxyProtocol.enabled and nginx.proxyProtocol.trustedAddresses and run helm upgrade.",
      ),
      /*
       * The quickstart (#13059) has no setting that turns IPv6 on for its
       * network, so it is left out. Its global probe reaches the ingress
       * on a port of its own once the ingress wants the PROXY protocol.
       */
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Behind a proxy of your own, make the proxy the only way in to OneUptime first: with the proxy on this server, publish OneUptime's ports on 127.0.0.1 only. Then set TRUSTED_PROXY_HOPS=2 in .env beside compose.quickstart.yml, one more for each further proxy such as a CDN, then run docker compose -f compose.quickstart.yml up -d. Behind a load balancer that ends the connection itself, have it send the PROXY protocol, then set INGRESS_PROXY_PROTOCOL=true, INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES and GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848 in .env, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  /*
   * The fix while the server cannot tell how it was installed: both. One
   * that can says its own (INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX).
   */
  [InstallationHealthFindingId.AddressMismatch]: {
    title: translationKey("Address"),
    guide: INSTALLATION_HEALTH_GUIDES.address,
    words: translationKey(
      "You opened OneUptime at {{openedAt}} (HOST {{openedHost}}, HTTP_PROTOCOL {{openedProtocol}}), but HOST is {{host}} and HTTP_PROTOCOL is {{httpProtocol}}, so links in emails and SMS point to {{linksAt}}.",
    ),
    fix: translationKey(
      "If people open OneUptime at {{openedAt}}, set HOST to {{openedHost}} and HTTP_PROTOCOL to {{openedProtocol}}: in config.env, then run npm start, on Docker Compose; as host and httpProtocol in the Helm values, then run helm upgrade, on Kubernetes. Otherwise, open OneUptime at {{linksAt}}.",
    ),
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]:
        INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerComposeQuickstart,
    },
  },
  [InstallationHealthFindingId.LiveUpdatesWebSocketBlocked]: {
    title: translationKey("Live updates"),
    guide: ONEUPTIME_HEALTH_GUIDES.liveUpdates,
    guideOn: {
      [ServerInstallKind.DockerCompose]: INSTALLATION_HEALTH_GUIDES.proxy,
      [ServerInstallKind.Kubernetes]: LIVE_UPDATES_GUIDE_ON_KUBERNETES,
    },
    words: translationKey(
      "Live updates cannot use WebSocket from this browser: a proxy in front of OneUptime does not forward the Upgrade header for {{path}}. Pages use long-polling meanwhile, which is slower and needs each page's requests to reach the same App server.",
    ),
    fix: translationKey(
      "Have the proxy forward the Upgrade and Connection headers for {{path}}, as the proxy guide shows.",
    ),
  },
  [InstallationHealthFindingId.LiveUpdatesCutOff]: {
    title: translationKey("Live updates"),
    guide: ONEUPTIME_HEALTH_GUIDES.liveUpdates,
    guideOn: {
      [ServerInstallKind.DockerCompose]: INSTALLATION_HEALTH_GUIDES.proxy,
      [ServerInstallKind.Kubernetes]: LIVE_UPDATES_GUIDE_ON_KUBERNETES,
    },
    words: translationKey(
      "A live updates connection from this browser to {{path}} was closed after {{duration}}: something between this browser and OneUptime, such as a proxy, closes connections that stay open, so pages stop updating until they reconnect.",
    ),
    fix: translationKey(
      "Have the proxy keep WebSocket connections to {{path}} open for longer than a minute, as the proxy guide shows.",
    ),
  },
  [InstallationHealthFindingId.LiveUpdatesUnreachable]: {
    title: translationKey("Live updates"),
    guide: ONEUPTIME_HEALTH_GUIDES.liveUpdates,
    guideOn: {
      [ServerInstallKind.DockerCompose]: INSTALLATION_HEALTH_GUIDES.proxy,
      [ServerInstallKind.Kubernetes]: LIVE_UPDATES_GUIDE_ON_KUBERNETES,
    },
    words: translationKey(
      "This browser could not open a live updates connection to {{address}}, over WebSocket or long-polling, so pages do not update on their own.",
    ),
    fix: translationKey(
      "Check that the proxy in front of OneUptime passes requests for {{address}} on to OneUptime, as the proxy guide shows.",
    ),
  },
  /*
   * While no one reason is behind most of them. One that is says its own
   * (INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS).
   */
  [InstallationHealthFindingId.RealtimeConnectionErrors]: {
    title: translationKey("Live updates"),
    guide: ONEUPTIME_HEALTH_GUIDES.liveUpdates,
    guideOn: {
      [ServerInstallKind.DockerCompose]: INSTALLATION_HEALTH_GUIDES.proxy,
      [ServerInstallKind.Kubernetes]: LIVE_UPDATES_GUIDE_ON_KUBERNETES,
    },
    words: translationKey(
      "{{connections}} to {{path}} failed in the last hour, so some pages do not update on their own.",
    ),
    fix: translationKey(
      "Check the proxy in front of OneUptime against the proxy guide: it forwards the Upgrade and Connection headers for {{path}}, and keeps each page's long-polling requests on one App server.",
    ),
  },
  /*
   * The fix that names the usual proxies' settings; the one of the proxy
   * the last address check named, when it named one (ProxyFixes).
   */
  [InstallationHealthFindingId.LiveUpdatesLongPollingOnly]: {
    title: translationKey("Live updates"),
    guide: ONEUPTIME_HEALTH_GUIDES.liveUpdates,
    guideOn: {
      [ServerInstallKind.DockerCompose]: INSTALLATION_HEALTH_GUIDES.proxy,
      [ServerInstallKind.Kubernetes]: LIVE_UPDATES_GUIDE_ON_KUBERNETES,
    },
    words: translationKey(
      "A proxy in front of OneUptime blocks WebSockets: none of the {{connections}} opened in the last day had a WebSocket, so pages use long-polling, which is slower and needs each page's requests to reach the same App server.",
    ),
    fix: PROXY_FIXES[ProxyFixKind.WebSocket].any,
  },
  /*
   * The address check's (#12976). Each fix names the usual proxies'
   * settings; a finding the check made says the one of the proxy it named
   * (ProxyFixes), and words for what it saw (AddressCheckFindings).
   */
  [InstallationHealthFindingId.ProxyRewritesHost]: {
    title: translationKey("Proxy"),
    guide: ONEUPTIME_HEALTH_GUIDES.proxyInFront,
    words: translationKey(
      "A proxy in front of OneUptime changes the host name: a request to {{address}} reached OneUptime as {{seen}}, so people who open {{address}} are told OneUptime is not set up for that address, and signing in fails.",
    ),
    fix: PROXY_FIXES[ProxyFixKind.Host].any,
  },
  [InstallationHealthFindingId.ProxyDropsForwardedProto]: {
    title: translationKey("Proxy"),
    guide: ONEUPTIME_HEALTH_GUIDES.proxyInFront,
    words: translationKey(
      "A proxy in front of OneUptime drops X-Forwarded-Proto: OneUptime took an HTTPS request to {{address}} for plain HTTP. Links it writes for status pages start with http://, the sign-in cookies of status pages and dashboards on custom domains are not kept on HTTPS, and Twilio's calls to incoming call policies are refused.",
    ),
    fix: PROXY_FIXES[ProxyFixKind.ForwardedProto].any,
  },
  [InstallationHealthFindingId.ProxyBlocksWebSocket]: {
    title: translationKey("Proxy"),
    guide: ONEUPTIME_HEALTH_GUIDES.proxyInFront,
    words: translationKey(
      "A proxy in front of OneUptime does not pass WebSocket connections on: a WebSocket request for {{path}} at {{address}} reached OneUptime without its Upgrade header. Live updates fall back to long-polling, which is slower and needs each page's requests to reach the same App server.",
    ),
    fix: PROXY_FIXES[ProxyFixKind.WebSocket].any,
  },
  [InstallationHealthFindingId.ProxyLimitsRequestSize]: {
    title: translationKey("Proxy"),
    guide: ONEUPTIME_HEALTH_GUIDES.proxyInFront,
    words: translationKey(
      "A proxy in front of OneUptime refused a request of {{size}} to {{address}} ({{answer}}). OneUptime takes requests of up to 50 MB, so larger attachments, probes' screenshots and telemetry batches fail.",
    ),
    fix: PROXY_FIXES[ProxyFixKind.RequestSize].any,
  },
  [InstallationHealthFindingId.ProxyBlocksGrpc]: {
    title: translationKey("Proxy"),
    guide: ONEUPTIME_HEALTH_GUIDES.proxyInFront,
    words: translationKey(
      "A gRPC call to {{address}} was answered with HTTP {{status}} and no gRPC status: the proxy in front of OneUptime does not pass OTLP over gRPC on, so exporters cannot send it there. OTLP over HTTP at /otlp works.",
    ),
    fix: PROXY_FIXES[ProxyFixKind.Grpc].any,
    // The standalone quickstart's own (#13059): it opens no gRPC port until .env says so.
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: getProxyFix(
        ProxyFixKind.Grpc,
        null,
        ServerInstallKind.DockerComposeQuickstart,
      ),
    },
  },
  /*
   * The Network check's findings (#12778). A host's title is the feature
   * it is for (INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES), and its words
   * say why, by what happened (INSTALLATION_HEALTH_NETWORK_WORDS).
   */
  [InstallationHealthFindingId.NetworkDnsFailed]: {
    title: translationKey("DNS"),
    guide: INSTALLATION_HEALTH_GUIDES.network,
    words: translationKey(
      "The DNS servers this server uses ({{resolvers}}) gave no address for {{hosts}}, so OneUptime cannot connect there.",
    ),
    fix: translationKey(
      "Check that the DNS servers OneUptime's containers ask ({{resolvers}}, from /etc/resolv.conf) can resolve {{hosts}}.",
    ),
  },
  [InstallationHealthFindingId.NetworkUnreachable]: {
    title: translationKey("Network"),
    guide: INSTALLATION_HEALTH_GUIDES.network,
    words: translationKey(
      "OneUptime could not connect to {{host}} on port {{port}} ({{error}}).",
    ),
    fix: translationKey(
      "Allow OneUptime's server to connect to {{host}} on port {{port}} in the firewall, the security group or the Kubernetes NetworkPolicy, or set HTTPS_PROXY to the outbound proxy this network requires.",
    ),
  },
  [InstallationHealthFindingId.NetworkTlsFailed]: {
    title: translationKey("Network"),
    guide: INSTALLATION_HEALTH_GUIDES.network,
    words: translationKey(
      "OneUptime reached {{host}}, but does not trust the certificate it was shown, issued by {{issuer}}: something on this network, such as a proxy, may be intercepting TLS.",
    ),
    fix: translationKey(
      "If this network inspects TLS, have OneUptime trust its certificate authority: TRUSTED_CA_CERTIFICATES_FILE in config.env on Docker Compose, ssl.trustedCaBundle on Kubernetes. Otherwise check that {{host}} is the right address.",
    ),
    // The one setting each install trusts a certificate authority with (#12974).
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "If this network inspects TLS, name its certificate authority's PEM file in TRUSTED_CA_CERTIFICATES_FILE in config.env and run npm start. Otherwise check that {{host}} is the right address.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "If this network inspects TLS, give its certificate authority in ssl.trustedCaBundle and run helm upgrade. Otherwise check that {{host}} is the right address.",
      ),
      /*
       * The quickstart mounts the file TRUSTED_CA_CERTIFICATES_FILE names,
       * a path Docker Compose reads from compose.quickstart.yml's folder.
       */
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "If this network inspects TLS, name its certificate authority's PEM file in TRUSTED_CA_CERTIFICATES_FILE in .env beside compose.quickstart.yml, as a path from the folder compose.quickstart.yml is in, then run docker compose -f compose.quickstart.yml up -d. Otherwise check that {{host}} is the right address.",
      ),
    },
  },
  [InstallationHealthFindingId.NetworkProxyFailed]: {
    title: translationKey("Network"),
    guide: INSTALLATION_HEALTH_GUIDES.network,
    words: translationKey(
      "The outbound proxy did not connect OneUptime to {{host}} on port {{port}} ({{error}}).",
    ),
    fix: translationKey(
      "Check that the outbound proxy set in HTTPS_PROXY lets OneUptime's server reach {{host}} on port {{port}}.",
    ),
  },
  [InstallationHealthFindingId.InsecureTlsBypass]: {
    title: translationKey("TLS certificate verification"),
    guide: ONEUPTIME_HEALTH_GUIDES.tlsCertificateVerification,
    words: translationKey(
      "NODE_TLS_REJECT_UNAUTHORIZED=0 disables TLS certificate verification for all outbound HTTPS connections.",
    ),
    fix: translationKey(
      "Remove NODE_TLS_REJECT_UNAUTHORIZED=0, and have OneUptime trust your own certificate authority instead: TRUSTED_CA_CERTIFICATES_FILE in config.env on Docker Compose, ssl.trustedCaBundle on Kubernetes.",
    ),
    /*
     * The setting that works on each install (#12974): on Docker Compose,
     * config.env passes neither NODE_TLS_REJECT_UNAUTHORIZED nor
     * NODE_EXTRA_CA_CERTS to a container.
     */
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Remove NODE_TLS_REJECT_UNAUTHORIZED=0 from the Docker Compose override file that sets it: config.env passes it to no container. To trust your own certificate authority, name its PEM file in TRUSTED_CA_CERTIFICATES_FILE in config.env, then run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set ssl.skipVerification to false and remove any NODE_TLS_REJECT_UNAUTHORIZED from extraEnv. To trust your own certificate authority, give it in ssl.trustedCaBundle, then run helm upgrade.",
      ),
      /*
       * Nor does the quickstart's .env: only a compose.quickstart.yml
       * someone changed, or a Compose file added with -f, sets it.
       */
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Remove NODE_TLS_REJECT_UNAUTHORIZED=0 from the Compose file that sets it, a compose.quickstart.yml you changed or a file you add with -f: .env passes it to no container. To trust your own certificate authority, name its PEM file in TRUSTED_CA_CERTIFICATES_FILE in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthFindingId.TrustedCaCertificatesUnreadable]: {
    title: translationKey("Your own certificate authority"),
    guide: ONEUPTIME_HEALTH_GUIDES.ownCertificateAuthority,
    words: translationKey(
      "OneUptime could not read the file of certificate authorities it was given to trust ({{reason}}), so it refuses the servers your own certificate authority signed.",
    ),
    fix: translationKey(
      "Point the setting at a readable PEM file of your certificate authorities, then restart OneUptime: TRUSTED_CA_CERTIFICATES_FILE in config.env on Docker Compose, ssl.trustedCaBundle on Kubernetes.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Put your certificate authorities' certificates, as PEM, in the file TRUSTED_CA_CERTIFICATES_FILE names in config.env, and let everyone read it (chmod 644). Then restart OneUptime: npm stop, then npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Check that ssl.trustedCaBundle names a ConfigMap or Secret that holds your certificate authorities under its key, then run helm upgrade and restart OneUptime's pods.",
      ),
      // Its services read the file when they start, so they restart (#13059).
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Put your certificate authorities' certificates, as PEM, in the file TRUSTED_CA_CERTIFICATES_FILE names in .env beside compose.quickstart.yml, and let everyone read it (chmod 644). Then restart OneUptime: docker compose -f compose.quickstart.yml restart.",
      ),
    },
  },
  [InstallationHealthFindingId.TrustedCaCertificateExpiry]: {
    title: translationKey("Your own certificate authority"),
    guide: ONEUPTIME_HEALTH_GUIDES.ownCertificateAuthority,
    words: translationKey(
      "{{subject}}, a certificate authority OneUptime trusts as your own, expired on {{expiresAt}}, so OneUptime refuses the servers it signed.",
    ),
    fix: translationKey(
      "Put its renewed certificate in the bundle OneUptime trusts, then restart OneUptime: the file TRUSTED_CA_CERTIFICATES_FILE names in config.env on Docker Compose, ssl.trustedCaBundle on Kubernetes.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Put its renewed certificate in the file TRUSTED_CA_CERTIFICATES_FILE names in config.env, then restart OneUptime: npm stop, then npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Put its renewed certificate in ssl.trustedCaBundle and run helm upgrade. With an existing ConfigMap or Secret, restart OneUptime's pods afterwards: they read it when they start.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Put its renewed certificate in the file TRUSTED_CA_CERTIFICATES_FILE names in .env beside compose.quickstart.yml, then restart OneUptime: docker compose -f compose.quickstart.yml restart.",
      ),
    },
  },
  [InstallationHealthFindingId.DatabaseTlsUnverified]: {
    title: translationKey("PostgreSQL TLS certificate"),
    guide: ONEUPTIME_HEALTH_GUIDES.postgresTlsCertificate,
    words: translationKey(
      "OneUptime connects to PostgreSQL over TLS but does not check its certificate (DATABASE_SSL_REJECT_UNAUTHORIZED is not true), even against a CA it was given: whoever can get between them can pose as the database and read what OneUptime sends it.",
    ),
    fix: translationKey(
      "Have OneUptime check the certificate: DATABASE_SSL_REJECT_UNAUTHORIZED=true in config.env on Docker Compose, externalPostgres.ssl.verify: true in the Helm values on Kubernetes. Give the CA that signed it too, unless a public CA did.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Set DATABASE_SSL_REJECT_UNAUTHORIZED=true in config.env, with the CA that signed the certificate in DATABASE_SSL_CA unless a public CA did, and run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set externalPostgres.ssl.verify: true in the Helm values, with the CA that signed the certificate in externalPostgres.ssl.ca unless a public CA did, and run helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set DATABASE_SSL_REJECT_UNAUTHORIZED=true in .env beside compose.quickstart.yml, with the CA that signed the certificate in DATABASE_SSL_CA unless a public CA did, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthFindingId.ShippedEncryptionSecret]: {
    title: translationKey("Encryption secret"),
    guide: ENCRYPTION_SECRET_ROTATION_GUIDE,
    words: translationKey(
      "ENCRYPTION_SECRET is still unset or set to a placeholder shipped in the repository, so encrypted credentials use a public key.",
    ),
    fix: translationKey(
      "On an install that already stores credentials, rotate it with npm run rotate-encryption-secret (Docker Compose) or the rotation Job (Kubernetes): changing the value alone makes stored credentials unreadable.",
    ),
    // Each install's own rotation (#12793, #12875).
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Run npm run rotate-encryption-secret -- --apply: it sets a new random ENCRYPTION_SECRET in config.env and encrypts what is stored again with it. Changing the value by hand makes stored credentials unreadable.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set encryptionSecret to a new random key and encryptionSecretRotation.previousSecret to a Secret that holds the old one, upgrade, then set encryptionSecretRotation.runJob to true and upgrade again. Changing encryptionSecret alone makes stored credentials unreadable.",
      ),
      /*
       * The quickstart has no rotation (#13059): what holds there, so no
       * one changes the key in .env and loses what is stored.
       */
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "The quickstart has no command that rotates ENCRYPTION_SECRET: a rotation runs OneUptime with a new key in ENCRYPTION_SECRET and the old one in ENCRYPTION_SECRET_PREVIOUS, then encrypts every stored value again with the new key, as only the full install's rotation does. Changing the value in .env beside compose.quickstart.yml alone makes stored credentials unreadable.",
      ),
    },
  },
  [InstallationHealthFindingId.ShippedProbeKey]: {
    title: translationKey("Global probe registration"),
    guide: INSTALLATION_HEALTH_GUIDES.registerProbeKey,
    words: translationKey(
      "REGISTER_PROBE_KEY is unset or still a value shipped in the OneUptime repository, so OneUptime refuses it and no probe can register as a global probe.",
    ),
    fix: translationKey(
      "Set REGISTER_PROBE_KEY to a long random value (openssl rand -hex 32 makes one): in config.env and run npm start (Docker Compose), or as registerProbeKey in your Helm values and run helm upgrade (Kubernetes). Give every global probe you run elsewhere the same value.",
    ),
    /*
     * The quickstart's own (#13059): init-secrets writes a value .env sets
     * into the server-secrets volume, and each service reads that volume
     * when it starts, so they restart too.
     */
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set REGISTER_PROBE_KEY to a long random value (openssl rand -hex 32 makes one) in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d and docker compose -f compose.quickstart.yml restart, so every service reads it. Give every global probe you run elsewhere the same value.",
      ),
    },
  },
  [InstallationHealthFindingId.ShippedClusterKey]: {
    title: translationKey("Cluster key"),
    guide: INSTALLATION_HEALTH_GUIDES.oneuptimeSecret,
    words: translationKey(
      "ONEUPTIME_SECRET is unset or still a value shipped in the OneUptime repository, so OneUptime refuses it from every caller: a script or integration that calls OneUptime with it fails.",
    ),
    fix: translationKey(
      "Set ONEUPTIME_SECRET to a long random value (openssl rand -hex 32 makes one): in config.env and run npm start (Docker Compose), or as oneuptimeSecret in your Helm values and run helm upgrade (Kubernetes).",
    ),
    // The quickstart's own, as REGISTER_PROBE_KEY's (#13059).
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set ONEUPTIME_SECRET to a long random value (openssl rand -hex 32 makes one) in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d and docker compose -f compose.quickstart.yml restart, so every service reads it.",
      ),
    },
  },
  [InstallationHealthFindingId.ShippedDatastorePassword]: {
    title: translationKey("Datastore passwords"),
    guide: INSTALLATION_HEALTH_GUIDES.datastorePasswords,
    words: translationKey(
      "These datastore passwords still hold a value shipped in the OneUptime repository, which is public: {{settings}}.",
    ),
    fix: translationKey(
      "With Docker Compose, npm start gives the ClickHouse and Valkey it runs a random password; change PostgreSQL's in PostgreSQL first, then set the same value in config.env and run npm start. On Kubernetes, and for a datastore OneUptime does not run, change the password on the datastore first, then in your Helm values or config.env.",
    ),
    /*
     * The quickstart's own (#13059): init-secrets writes each value .env
     * sets into the server-secrets volume. ClickHouse and Valkey read it
     * whenever they start; PostgreSQL only when it creates its database.
     */
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set a new random value (openssl rand -hex 32 makes one) for each in .env beside compose.quickstart.yml: the ClickHouse and Valkey the quickstart runs take theirs at every start, and PostgreSQL takes DATABASE_PASSWORD only when it creates its database, so change PostgreSQL's in PostgreSQL first. Then run docker compose -f compose.quickstart.yml up -d and docker compose -f compose.quickstart.yml restart. For a datastore OneUptime does not run, change the password on the datastore first, then in .env.",
      ),
    },
  },
  [InstallationHealthFindingId.MasterAdminWithoutTwoFactor]: {
    title: translationKey("Two-factor authentication"),
    guide: ONEUPTIME_HEALTH_GUIDES.masterAdminTwoFactor,
    words: translationKey(
      "A password alone signs in {{admins}}: {{emails}}. A master admin can change every setting of this server and manage every project and user, so a stolen password would be enough to take it over.",
    ),
    fix: translationKey(
      "Each of them turns on two-factor authentication on their own profile in the Dashboard, under Two-factor authentication. Or require it of every master admin in the Admin Dashboard, under Settings > Authentication, and each of them sets it up at their next sign-in. Master admins whose accounts single sign-on made, with a password OneUptime generated, are left out: their identity provider asks for the second factor.",
    ),
  },
  [InstallationHealthFindingId.InboundEmailSecretMissing]: {
    title: translationKey("Incoming email"),
    guide: INSTALLATION_HEALTH_GUIDES.inboundEmailSecret,
    words: translationKey(
      "INBOUND_EMAIL_DOMAIN is set, but INBOUND_EMAIL_WEBHOOK_SECRET is unset, blank or a placeholder, so OneUptime refuses every email delivered to the inbound domain: none reaches an Incoming Email monitor or a workflow.",
    ),
    fix: translationKey(
      "Set INBOUND_EMAIL_WEBHOOK_SECRET to the long random value the Destination URL in SendGrid's Inbound Parse settings ends with, changing that URL first if it does not end with one of your own: in config.env and run npm start (Docker Compose), or as inboundEmail.webhookSecret in your Helm values and run helm upgrade (Kubernetes).",
    ),
    // The quickstart's own (#13059).
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set INBOUND_EMAIL_WEBHOOK_SECRET to the long random value the Destination URL in SendGrid's Inbound Parse settings ends with, changing that URL first if it does not end with one of your own: in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthFindingId.EncryptionSecretMismatch]: {
    title: translationKey("Encryption secret"),
    guide: INSTALLATION_HEALTH_GUIDES.encryptionSecretMismatch,
    words: translationKey(
      "ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
    ),
    fix: translationKey(
      "Set ENCRYPTION_SECRET back to the value it had when the data was written (your config.env backup, the <release>-secrets Secret, or your secret store).",
    ),
    /*
     * The quickstart's own (#13059): its key is in the server-secrets
     * volume, which oneuptime-secrets.tar backs up, and a value in .env
     * is written over it when init-secrets runs again. The app and the
     * ingress read it only as they start, so both are recreated. Byte for
     * byte EncryptionKeyCheck's ENCRYPTION_SECRET_MISMATCH_FIX_ON, which
     * the app says as it refuses to start.
     */
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set ENCRYPTION_SECRET back to the value it had when the data was written: the quickstart keeps it in its server-secrets volume, which oneuptime-secrets.tar backs up (tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET prints it). Put that value in ENCRYPTION_SECRET in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d --force-recreate app ingress.",
      ),
    },
  },
  [InstallationHealthFindingId.EncryptionSecretUnchecked]: {
    title: translationKey("Encryption secret"),
    guide: ONEUPTIME_HEALTH_GUIDES.checksThatCouldNotRun,
    words: translationKey(
      "OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with.",
    ),
    fix: translationKey(
      "Make sure PostgreSQL answers and every migration has run, then open this page again.",
    ),
  },
  [InstallationHealthFindingId.TelemetryFireAndForget]: {
    title: translationKey("Telemetry writes"),
    guide: INSTALLATION_HEALTH_GUIDES.changedDefaults,
    words: translationKey(
      "TELEMETRY_WAIT_FOR_ASYNC_INSERT is off, so OneUptime acknowledges telemetry, audit log entries and metrics before ClickHouse has stored them: a write ClickHouse refuses, or holds when it stops, is lost.",
    ),
    fix: translationKey(
      "Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env and run npm start, or set telemetryWaitForAsyncInsert to true in your Helm values, so each write is acknowledged once ClickHouse has stored it.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env and run npm start, so each write is acknowledged once ClickHouse has stored it.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set telemetryWaitForAsyncInsert to true in your Helm values and run helm upgrade, so each write is acknowledged once ClickHouse has stored it.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d, so each write is acknowledged once ClickHouse has stored it.",
      ),
    },
  },
  [InstallationHealthFindingId.InvalidEnvironmentConfig]: {
    title: translationKey("Environment configuration"),
    guide: ONEUPTIME_HEALTH_GUIDES.environmentConfiguration,
    words: translationKey(
      "Invalid environment variable values fell back to defaults: {{vars}}.",
    ),
    fix: translationKey(
      "Fix them in config.env and run npm start (Docker Compose), or in your Helm values and run helm upgrade (Kubernetes).",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Fix the formatting of those environment variables in config.env, then run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Fix the formatting of those environment variables in your Helm values, then apply them with helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Fix the formatting of those environment variables in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  /*
   * The title of every finding the chart wrote, whose words and fix are
   * the chart's own; the words and fix here say they could not be read.
   */
  [InstallationHealthFindingId.ChartConfiguration]: {
    title: translationKey("Helm chart"),
    guide: CHART_FINDINGS_GUIDE,
    words: translationKey(
      "OneUptime could not read what the Helm chart found wrong with your values (the ConfigMap <release>-chart-findings, mounted into the app pod), so the warnings helm install and helm upgrade print are not on this page.",
    ),
    fix: translationKey(
      "Run helm upgrade, or sync the application in Argo CD, so the chart writes them again, then check again. Until then, kubectl get configmap <release>-chart-findings -o yaml shows them.",
    ),
  },
  [InstallationHealthFindingId.TlsCertificateExpiry]: {
    title: translationKey("TLS certificate"),
    guide: ONEUPTIME_HEALTH_GUIDES.tlsCertificate,
    words: translationKey(
      "The TLS certificate for {{domain}} has expired, so browsers will reject HTTPS connections.",
    ),
    fix: translationKey(
      "Check the domain's DNS record and that port 80 reaches this server from the internet. Each order logs Let's Encrypt's reason in the app or worker logs: look for CoreSSL for HOST, or for the domain.",
    ),
  },
  [InstallationHealthFindingId.TlsServedCertificate]: {
    title: translationKey("TLS certificate"),
    guide: INSTALLATION_HEALTH_GUIDES.tlsCertificates,
    words: translationKey(
      "People who open https://{{address}} get a certificate browsers do not trust, issued by {{issuer}} ({{reason}}).",
    ),
    fix: translationKey(
      "Serve a certificate from an authority browsers trust, with its whole chain, where TLS ends: OneUptime's ingress, your proxy, load balancer or cert-manager.",
    ),
  },
  [InstallationHealthFindingId.EnterpriseLicenseExpiring]: {
    title: translationKey("Enterprise license"),
    guide: ONEUPTIME_HEALTH_GUIDES.enterpriseLicense,
    words: translationKey(
      "The OneUptime Enterprise license has expired or is invalid, so Enterprise features are restricted.",
    ),
    fix: translationKey(
      "Renew or update your license under Settings > License in the Admin Dashboard.",
    ),
  },
  [InstallationHealthFindingId.ExtendedSendingChannelFailing]: {
    title: translationKey("Messaging channel"),
    guide: ONEUPTIME_HEALTH_GUIDES.messagingChannel,
    words: translationKey("{{channel}} notifications are failing: {{error}}"),
    fix: translationKey(
      "Verify the {{channel}} credentials and configuration in the Admin Dashboard under Settings.",
    ),
  },
  /*
   * Each kind of callback refused says what its refusals stop
   * (TWILIO_CALLBACKS_REFUSED_WORDS): an SMS's delivery status is the
   * catalogue's.
   */
  [InstallationHealthFindingId.TwilioCallbacksRefused]: {
    title: translationKey("Twilio callbacks refused"),
    guide: INSTALLATION_HEALTH_GUIDES.twilioCallbacksRefused,
    words: TWILIO_CALLBACKS_REFUSED_WORDS[TwilioCallbackKey.SmsStatus].words,
    fix: translationKey(
      "Check that every proxy between Twilio and OneUptime passes on the path, the query string, the body and the X-Twilio-Signature header unchanged, without a redirect, and that HOST and HTTP_PROTOCOL in config.env, or host and httpProtocol in your Helm values, name the address Twilio calls.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Check that every proxy between Twilio and OneUptime passes on the path, the query string, the body and the X-Twilio-Signature header unchanged, without a redirect, and that HOST and HTTP_PROTOCOL in config.env name the address Twilio calls.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Check that every proxy between Twilio and OneUptime passes on the path, the query string, the body and the X-Twilio-Signature header unchanged, without a redirect, and that host and httpProtocol in your Helm values name the address Twilio calls.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Check that every proxy between Twilio and OneUptime passes on the path, the query string, the body and the X-Twilio-Signature header unchanged, without a redirect, and that HOST and HTTP_PROTOCOL in .env beside compose.quickstart.yml name the address Twilio calls.",
      ),
    },
  },
  /*
   * By what waited for its status: SMS, calls or both
   * (TWILIO_CALLBACKS_NOT_REACHING_WORDS). SMS alone is the catalogue's.
   */
  [InstallationHealthFindingId.TwilioCallbacksNotReaching]: {
    title: translationKey("Twilio callbacks are not reaching this server"),
    guide: INSTALLATION_HEALTH_GUIDES.twilioCallbacksNotReaching,
    words: TWILIO_CALLBACKS_NOT_REACHING_WORDS.sms,
    fix: translationKey(
      "Make OneUptime reachable from the internet for Twilio's callbacks, as the guide shows, and check that HOST and HTTP_PROTOCOL in config.env, or host and httpProtocol in your Helm values, name the address Twilio reaches it at.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Make OneUptime reachable from the internet for Twilio's callbacks, as the guide shows, and check that HOST and HTTP_PROTOCOL in config.env name the address Twilio reaches it at.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Make OneUptime reachable from the internet for Twilio's callbacks, as the guide shows, and check that host and httpProtocol in your Helm values name the address Twilio reaches it at.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Make OneUptime reachable from the internet for Twilio's callbacks, as the guide shows, and check that HOST and HTTP_PROTOCOL in .env beside compose.quickstart.yml name the address Twilio reaches it at.",
      ),
    },
  },
  [InstallationHealthFindingId.CustomChannelFailing]: {
    title: translationKey("Custom channel"),
    guide: ONEUPTIME_HEALTH_GUIDES.customChannel,
    words: translationKey(
      "Pages through custom channel {{name}} have failed since {{since}} ({{reason}}), so they don't arrive.",
    ),
    fix: translationKey(
      "Check the service at the channel's URL, then select Send test on the Custom Channels page in the Admin Dashboard, under Settings.",
    ),
  },
  [InstallationHealthFindingId.OnCallPagesFailing]: {
    title: translationKey("On-call pages"),
    guide: ONEUPTIME_HEALTH_GUIDES.onCallPagesFailing,
    words: translationKey(
      "{{pages}} failed to deliver in the last hour: {{reasons}}.",
    ),
    fix: translationKey(
      "Open Delivery under OneUptime Health to see what each code means and how many projects it affects, then fix the settings or the provider account it names: the server's under Settings, a project's own in that project.",
    ),
  },
  [InstallationHealthFindingId.OnCallPolicyRunsNotStarted]: {
    title: translationKey("On-call policies"),
    guide: ONEUPTIME_HEALTH_GUIDES.onCallPolicyRunsNotStarted,
    words: translationKey(
      "{{runs}} did not start in the last hour, and paged nobody.",
    ),
    fix: translationKey(
      'The app and worker logs name each policy, the incident, alert or episode it was for, and why: look for "could not be started". That record\'s on-call tab shows the runs that did start.',
    ),
  },
  [InstallationHealthFindingId.EmailComplaintRateHigh]: {
    title: translationKey("Email spam complaints"),
    guide: ONEUPTIME_HEALTH_GUIDES.emailBouncesAndSpamComplaints,
    words: translationKey(
      "Recipients marked {{complaints}} as spam in the last 24 hours, {{rate}}% of the {{sent}} the server sent. Mail services review an account whose complaint rate passes 0.1%.",
    ),
    fix: translationKey(
      "Send status page emails only to subscribers who asked for them, and keep unsubscribing one click away. At 0.5%, Amazon SES may pause the account, and then every email fails.",
    ),
  },
  [InstallationHealthFindingId.EmailBounceRateHigh]: {
    title: translationKey("Email bounces"),
    guide: ONEUPTIME_HEALTH_GUIDES.emailBouncesAndSpamComplaints,
    words: translationKey(
      "{{bounces}} bounced for good in the last 24 hours, {{rate}}% of the {{sent}} the server sent. Mail services review an account whose bounce rate reaches 5%.",
    ),
    fix: translationKey(
      "Settings > Emails lists the addresses the mail service refused, and a project's Email Log marks each email that bounced: take those addresses off status page subscribers and notification methods. At 10%, Amazon SES may pause the account, and then every email fails.",
    ),
  },
  /*
   * Each problem has words and a fix of its own (WORKSPACE_APP_PROBLEM_WORDS),
   * which its finding says: these are the words of one set up in part.
   */
  [InstallationHealthFindingId.WorkspaceAppFailing]: {
    title: WORKSPACE_APPS_TITLE,
    guide: ONEUPTIME_HEALTH_GUIDES.workspaceApps,
    ...WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.SettingMissing],
    fixOn: INSTALLATION_HEALTH_WORKSPACE_APP_SETTING_MISSING_FIX_ON,
  },
  [InstallationHealthFindingId.OutageNotificationsReachNobody]: {
    title: translationKey("Outage notifications reach nobody"),
    guide: ONEUPTIME_HEALTH_GUIDES.outageNotificationsReachNobody,
    words: translationKey(
      "When this server's email stops working, no master admin is told: none has a device push reaches, and no number is texted.",
    ),
    fix: translationKey(
      "Sign in to the OneUptime app as a master admin, or give a number to text under Outage Notifications on the Emails page in the Admin Dashboard, under Settings. Send Test there says what each way did.",
    ),
  },
  [InstallationHealthFindingId.UpdateAvailable]: {
    title: translationKey("Version"),
    guide: INSTALLATION_HEALTH_GUIDES.upgrading,
    /*
     * The standalone quickstart updates as its own section says, which the
     * upgrading guide does not cover.
     */
    guideOn: {
      [ServerInstallKind.DockerCompose]: INSTALLATION_HEALTH_GUIDES.upgrading,
      [ServerInstallKind.Kubernetes]: INSTALLATION_HEALTH_GUIDES.upgrading,
      [ServerInstallKind.DockerComposeQuickstart]:
        INSTALLATION_HEALTH_GUIDES.updateTheQuickstart,
    },
    words: translationKey(
      "This server runs OneUptime {{current}}. {{latest}} is out.",
    ),
    fix: translationKey(
      "Back up, then update: npm run update on Docker Compose, helm upgrade on Kubernetes.",
    ),
    fixOn: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Back up, then update with npm run update.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Back up, then update with helm repo update and helm upgrade.",
      ),
      /*
       * The standalone quickstart has no npm run update: its update
       * downloads the file again, which carries each release's settings,
       * then pulls the images and starts them (#12818).
       */
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Back up, then update: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  /*
   * A check whose own read failed (#12759). Its finding is titled by the
   * check (INSTALLATION_HEALTH_CHECK_TITLES) and says why
   * (INSTALLATION_HEALTH_UNCHECKED_WORDS): these are its words where the
   * check is not known.
   */
  [InstallationHealthFindingId.Unchecked]: {
    title: translationKey("Checks that could not run"),
    guide: ONEUPTIME_HEALTH_GUIDES.checksThatCouldNotRun,
    words:
      INSTALLATION_HEALTH_UNCHECKED_WORDS[
        InstallationHealthUncheckedReason.Failed
      ],
    fix: INSTALLATION_HEALTH_UNCHECKED_FIX.failed,
  },
};

/*
 * A datastore's finding when its ping did not answer in time (#12760): one
 * that takes connections and hangs does not answer either, and its fix is
 * not to start it.
 */
export const INSTALLATION_HEALTH_SLOW_PING_WORDS: Readonly<{
  words: string;
  fix: string;
}> = {
  words: translationKey(
    "{{datastore}} took more than {{seconds}} to answer a ping.",
  ),
  fix: translationKey(
    "Check that {{datastore}} is not overloaded or stuck, and read its log for the reason.",
  ),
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

// How many monitors a probe holds, or fails while others pass (#12957).
export const INSTALLATION_HEALTH_MONITORS: InstallationHealthPluralWords = {
  one: translationKey("{{count}} monitor"),
  other: translationKey("{{count}} monitors"),
};

/*
 * How long a live updates connection stayed open (#12776), and how long a
 * read or a ping had (#12760).
 */
export const INSTALLATION_HEALTH_SECONDS: InstallationHealthPluralWords = {
  one: translationKey("{{count}} second"),
  other: translationKey("{{count}} seconds"),
};

// How many live updates connections the App servers refused (#12776).
export const INSTALLATION_HEALTH_LIVE_UPDATES_CONNECTIONS: InstallationHealthPluralWords =
  {
    one: translationKey("{{count}} live updates connection"),
    other: translationKey("{{count}} live updates connections"),
  };

// How many on-call pages failed to deliver in the last hour (#12948).
export const INSTALLATION_HEALTH_ON_CALL_PAGES: InstallationHealthPluralWords =
  {
    one: translationKey("{{count}} on-call page"),
    other: translationKey("{{count}} on-call pages"),
  };

// How many on-call policy runs never started in the last hour (#12948).
export const INSTALLATION_HEALTH_ON_CALL_POLICY_RUNS: InstallationHealthPluralWords =
  {
    one: translationKey("{{count}} on-call policy run"),
    other: translationKey("{{count}} on-call policy runs"),
  };

// How many of the server's emails were sent, bounced or marked as spam (#12950).
export const INSTALLATION_HEALTH_EMAILS: InstallationHealthPluralWords = {
  one: translationKey("{{count}} email"),
  other: translationKey("{{count}} emails"),
};

/*
 * A behind global probe's fix while App replicas refuse the probes their
 * work: nothing on the probe would help (#11322).
 */
export const INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX: string =
  translationKey(
    "Nothing on the probe needs to change: the App replicas are not handing it its work (see Probe scheduling above), and it catches up once they do.",
  );

// A silent global Runner's words while another one heartbeats (#12963).
export const INSTALLATION_HEALTH_GLOBAL_RUNNER_SILENT_WITH_OTHERS_WORDS: string =
  translationKey(
    "{{runner}} has not heartbeated since {{time}}. Runbook steps that use global Runners run on the others until it is back.",
  );

/*
 * A global probe's words that stopped reporting while another still
 * reports (#12953), by what it leaves: monitors that no other probe checks
 * only, monitors checked from fewer probes than set only, or no monitor.
 * While it leaves both, the catalogue's.
 */
export const INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS: {
  unchecked: string;
  fewer: string;
  unused: string;
} = {
  unchecked: translationKey(
    "Global probe {{probe}} has not reported since {{time}}. {{unchecked}}.",
  ),
  fewer: translationKey(
    "Global probe {{probe}} has not reported since {{time}}. {{fewer}}.",
  ),
  unused: translationKey(
    "Global probe {{probe}} has not reported since {{time}}, and no monitor uses it.",
  ),
};

// The fix of a global probe that stopped while no monitor uses it (#12953).
export const INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX: string =
  translationKey(
    "Start the probe again if you still need it (its log says why it stopped), or delete it under Settings > Global Probes: no monitor uses it.",
  );

// The monitors a global probe that stopped leaves checked by no other probe (#12953).
export const INSTALLATION_HEALTH_MONITORS_CHECKED_BY_NO_OTHER_PROBE: InstallationHealthPluralWords =
  {
    one: translationKey("{{count}} monitor is checked by no other probe"),
    other: translationKey("{{count}} monitors are checked by no other probe"),
  };

// And those another probe checks too (#12953).
export const INSTALLATION_HEALTH_MONITORS_CHECKED_FROM_FEWER_PROBES: InstallationHealthPluralWords =
  {
    one: translationKey(
      "{{count}} monitor is checked from fewer probes than set",
    ),
    other: translationKey(
      "{{count}} monitors are checked from fewer probes than set",
    ),
  };

/*
 * The fix of the global Runner the install runs itself (#12963,
 * BundledGlobalRunner): Docker Compose's service, or the Helm chart's
 * deployment, and how to run without it.
 */
export const INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX: string =
  translationKey(
    "Check that the global-runner service is running in Docker Compose, or the globalRunner deployment in the Helm chart, and read its log for the reason. To run without it, set GLOBAL_RUNNER_REPLICAS=0 in config.env, or globalRunner.enabled to false in the Helm values.",
  );

// The same fix in the words of each install (InstallKindWords, #12793).
export const INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON: InstallKindWords =
  {
    [ServerInstallKind.DockerCompose]: translationKey(
      "Check that the global-runner service is running, and read its log for the reason. To run without it, set GLOBAL_RUNNER_REPLICAS=0 in config.env, then run npm start.",
    ),
    [ServerInstallKind.Kubernetes]: translationKey(
      "Check that the globalRunner deployment is running, and read its log for the reason. To run without it, set globalRunner.enabled to false in your Helm values, then run helm upgrade.",
    ),
    // The standalone quickstart runs it as the global-runner service too (#13059).
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Check that the global-runner service is running, and read its log for the reason: docker compose -f compose.quickstart.yml logs global-runner. To run without it, set GLOBAL_RUNNER_REPLICAS=0 in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  };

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
 * (INSTALLATION_HEALTH_COMPOSE_PROBE_FIX). These are the words for a probe
 * whose copies OneUptime did not hear from: the Helm chart's probes, Docker
 * Compose's needing more copies than its one, and probes run by hand have
 * their own (ProbeFixOnDeployment, #12962).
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

/*
 * The same fixes on the standalone quickstart (compose.quickstart.yml,
 * #13059), whose probe-1 says it is set by GLOBAL_PROBE_1_* in the .env
 * beside compose.quickstart.yml: each with the same {{placeholders}}.
 * Docker Compose and Kubernetes read INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.
 */
export const INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON: Readonly<{
  monitorChecks: InstallKindWords;
  devicePolls: InstallKindWords;
  devicePollsOneCopy: InstallKindWords;
}> = {
  monitorChecks: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Give the probe more CPU and memory, or let it check more monitors at once: raise {{setting}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  devicePolls: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Let the probe poll more devices at once, and give it the CPU to match: raise {{setting}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
  devicePollsOneCopy: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set {{setting}} in .env beside compose.quickstart.yml to {{value}}, then run docker compose -f compose.quickstart.yml up -d, and give it the CPU to match.",
    ),
  },
};

/*
 * INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX on the standalone quickstart
 * (#13059), for a probe that did not say whose settings it is set by: the
 * quickstart runs one global probe, probe-1, so its settings are named,
 * with the GLOBAL_PROBE_1_NAME it goes with, and never a Helm value. Being
 * caught up holds there as it is.
 */
export const INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON: Readonly<{
  oneCopy: InstallKindWords;
  copies: InstallKindWords;
}> = {
  oneCopy: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in .env beside compose.quickstart.yml to {{value}} if GLOBAL_PROBE_1_NAME is the probe's name, then run docker compose -f compose.quickstart.yml up -d, and give it the CPU to match.",
    ),
  },
  copies: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set, which takes more than one copy of it. To keep up, set GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in .env beside compose.quickstart.yml to {{value}} if GLOBAL_PROBE_1_NAME is the probe's name, then run docker compose -f compose.quickstart.yml up -d and give it the CPU to match, and run more copies of it on other hosts, {{copies}} in all, as custom probes with its ID and key and PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to {{value}}.",
    ),
  },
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

/*
 * The TLS finding's words with its last order's reason (#12969): Let's
 * Encrypt's own answer and its next step, as the order recorded it, in
 * English.
 */
export const INSTALLATION_HEALTH_TLS_EXPIRED_REASON_WORDS: string =
  translationKey(
    "The TLS certificate for {{domain}} has expired, so browsers will reject HTTPS connections. Its last order failed: {{reason}}",
  );
export const INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS: string =
  translationKey(
    "Automatic TLS certificate renewal for {{domain}} has failed repeatedly: {{reason}}",
  );
export const INSTALLATION_HEALTH_TLS_EXPIRING_REASON_WORDS: string =
  translationKey(
    "The TLS certificate for {{domain}} expires in {{expiresIn}}, and its last renewal failed: {{reason}}",
  );

/*
 * HOST's first certificate, which Let's Encrypt has not issued (#12970):
 * people get the ingress's temporary one meanwhile.
 */
export const INSTALLATION_HEALTH_TLS_NOT_ISSUED_REASON_WORDS: string =
  translationKey(
    "People who open https://{{domain}} get a temporary certificate: Let's Encrypt has not issued one yet: {{reason}}",
  );
export const INSTALLATION_HEALTH_TLS_NOT_ISSUED_WORDS: string = translationKey(
  "People who open https://{{domain}} get a temporary certificate: Let's Encrypt has not issued one yet.",
);

const INSTALLATION_HEALTH_SERVED_CERTIFICATE_RENEW_FIX: string = translationKey(
  "Renew it where it is issued: your proxy, load balancer or cert-manager. OneUptime renews the certificates it orders by itself, and its CoreSSL log lines say why a renewal failed.",
);

/*
 * The certificate people get at HOST (#12970), by what the server read:
 * its words and its fix. A valid one says nothing.
 */
export const INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS: Readonly<
  Record<
    ServedCertificateState,
    { level: InstallationHealthLevel; words: string; fix: string } | null
  >
> = {
  [ServedCertificateState.Placeholder]: {
    level: InstallationHealthLevel.Fix,
    words: translationKey(
      "People who open https://{{address}} get a temporary certificate, which browsers refuse: Let's Encrypt has not issued one yet.",
    ),
    fix: translationKey(
      "OneUptime orders one by itself while PROVISION_SSL=true: look for CoreSSL in the app or worker logs for each attempt. If it holds one already, the ingress has not loaded it: look for CoreSSL in the ingress's logs.",
    ),
  },
  [ServedCertificateState.Untrusted]: {
    level: InstallationHealthLevel.Fix,
    words: translationKey(
      "People who open https://{{address}} get a certificate browsers do not trust, issued by {{issuer}} ({{reason}}).",
    ),
    fix: translationKey(
      "Serve a certificate from an authority browsers trust, with its whole chain, where TLS ends: OneUptime's ingress, your proxy, load balancer or cert-manager.",
    ),
  },
  [ServedCertificateState.WrongName]: {
    level: InstallationHealthLevel.Fix,
    words: translationKey(
      "People who open https://{{address}} get a certificate for another name, issued by {{issuer}}, so browsers refuse it.",
    ),
    fix: translationKey(
      "Serve a certificate whose names include {{address}} where TLS ends: OneUptime's ingress, your proxy, load balancer or cert-manager.",
    ),
  },
  [ServedCertificateState.Expired]: {
    level: InstallationHealthLevel.Fix,
    words: translationKey(
      "The certificate people get at {{address}}, issued by {{issuer}}, expired on {{expiresAt}}, so browsers refuse it.",
    ),
    fix: INSTALLATION_HEALTH_SERVED_CERTIFICATE_RENEW_FIX,
  },
  [ServedCertificateState.ExpiringSoon]: {
    level: InstallationHealthLevel.Warn,
    words: translationKey(
      "The certificate people get at {{address}}, issued by {{issuer}}, expires in {{expiresIn}}, on {{expiresAt}}.",
    ),
    fix: INSTALLATION_HEALTH_SERVED_CERTIFICATE_RENEW_FIX,
  },
  // Could not be opened from here: said, never as something to fix.
  [ServedCertificateState.Unreachable]: {
    level: InstallationHealthLevel.Warn,
    words: translationKey(
      "OneUptime could not check the certificate people get at https://{{address}}: this server could not open it ({{reason}}).",
    ),
    fix: translationKey(
      "Nothing to change if https://{{address}} opens in a browser without a warning: hairpin NAT or split DNS can keep a server from opening its own address. To watch its certificate anyway, add an SSL Certificate monitor on https://{{address}} in any project.",
    ),
  },
  [ServedCertificateState.Ok]: null,
};

/*
 * The same, when the ingress serves your own certificate for HOST
 * (SSL_CERTIFICATE_FILE, #12971): its temporary one means yours cannot be
 * served, and a renewed one goes where its files or Secret are. A state
 * left out says what INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS says.
 * `fixOn`: the standalone quickstart's own fix (#13059), whose ingress
 * reads the certs folder beside compose.quickstart.yml.
 */
const INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_RENEW_FIX: string =
  translationKey(
    "Put the renewed certificate and its key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name (Docker Compose), or in the Secret ssl.certificate.existingSecret names (Kubernetes): the ingress serves them within a minute or two, with no restart.",
  );

const INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_RENEW_FIX_ON: InstallKindWords =
  {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Put the renewed certificate and its key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name in .env beside compose.quickstart.yml, in the certs folder beside it: the ingress serves them within a minute or two, with no restart.",
    ),
  };

export const INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS: Readonly<
  Partial<
    Record<
      ServedCertificateState,
      {
        words?: string | undefined;
        fix: string;
        fixOn?: InstallKindWords | undefined;
      }
    >
  >
> = {
  [ServedCertificateState.Placeholder]: {
    words: translationKey(
      "People who open https://{{address}} get a temporary certificate, which browsers refuse: the ingress cannot serve your own certificate.",
    ),
    fix: translationKey(
      "The ingress's log says why, as npm run doctor (Docker Compose) and diagnose.sh (Kubernetes) do: a key that is not the certificate's, a certificate that does not cover HOST or has expired, or a file it cannot read. Fix that, and the ingress serves your certificate within a minute or two, with no restart.",
    ),
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "The ingress's log says why (docker compose -f compose.quickstart.yml logs ingress): a key that is not the certificate's, a certificate that does not cover HOST or has expired, or a file it cannot read. Fix that, and the ingress serves your certificate within a minute or two, with no restart.",
      ),
    },
  },
  [ServedCertificateState.Untrusted]: {
    fix: translationKey(
      "Put your certificate, followed by its whole chain, in the file SSL_CERTIFICATE_FILE names (Docker Compose) or the Secret ssl.certificate.existingSecret names (Kubernetes). If your own certificate authority issued it, have OneUptime trust that authority too: TRUSTED_CA_CERTIFICATES_FILE, or ssl.trustedCaBundle.",
    ),
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Put your certificate, followed by its whole chain, in the file SSL_CERTIFICATE_FILE names in .env beside compose.quickstart.yml. If your own certificate authority issued it, have OneUptime trust that authority too: TRUSTED_CA_CERTIFICATES_FILE in .env, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [ServedCertificateState.Expired]: {
    fix: INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_RENEW_FIX,
    fixOn: INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_RENEW_FIX_ON,
  },
  [ServedCertificateState.ExpiringSoon]: {
    fix: INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_RENEW_FIX,
    fixOn: INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_RENEW_FIX_ON,
  },
};

// An issuer that does not name itself, as a TLS finding names it.
export const SERVED_CERTIFICATE_UNNAMED_ISSUER: string = "an unnamed issuer";

/*
 * HOST's TLS fix by what its last order failed on (#12969), each naming the
 * CoreSSL lines, where every attempt logs Let's Encrypt's reason. A cause
 * not here keeps the finding's own fix.
 */
const INSTALLATION_HEALTH_TLS_RATE_LIMIT_FIX: string = translationKey(
  "Nothing to change: OneUptime orders again once Let's Encrypt's limit has passed. Look for CoreSSL in the app or worker logs for each attempt.",
);

export const INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE: Readonly<
  Partial<Record<CertificateOrderFailureCause, string>>
> = {
  [CertificateOrderFailureCause.Dns]: translationKey(
    "Point the A or AAAA record of {{domain}} at this server. Look for CoreSSL in the app or worker logs for each attempt.",
  ),
  [CertificateOrderFailureCause.Caa]: translationKey(
    "Add letsencrypt.org to the CAA record of {{domain}}, or remove the record. Look for CoreSSL in the app or worker logs for each attempt.",
  ),
  [CertificateOrderFailureCause.NameRateLimit]:
    INSTALLATION_HEALTH_TLS_RATE_LIMIT_FIX,
  [CertificateOrderFailureCause.AccountRateLimit]:
    INSTALLATION_HEALTH_TLS_RATE_LIMIT_FIX,
  [CertificateOrderFailureCause.Connection]: translationKey(
    "Open port 80 of this server to the internet, so Let's Encrypt can check {{domain}}. Look for CoreSSL in the app or worker logs for each attempt.",
  ),
  [CertificateOrderFailureCause.IncorrectResponse]: translationKey(
    "Have port 80 of {{domain}} reach OneUptime: a proxy in front of it must pass /.well-known/acme-challenge/ on. Look for CoreSSL in the app or worker logs for each attempt.",
  ),
  [CertificateOrderFailureCause.SelfCheck]: translationKey(
    "Let OneUptime reach http://{{domain}}/ from inside its own network: hairpin NAT, split DNS or the outbound proxy can stop it. Look for CoreSSL in the app or worker logs for each attempt.",
  ),
  [CertificateOrderFailureCause.LetsEncryptUnreachable]: translationKey(
    "Let this server reach acme-v02.api.letsencrypt.org over HTTPS, directly or through HTTPS_PROXY. Look for CoreSSL in the app or worker logs for each attempt.",
  ),
  [CertificateOrderFailureCause.RejectedName]: translationKey(
    "Set HOST to a public domain name: Let's Encrypt does not issue certificates for {{domain}}.",
  ),
};

// How much of an order's reason a TLS finding shows.
export const TLS_REASON_LENGTH: number = 400;

// Variant wording for an Enterprise license currently in its grace period.
export const INSTALLATION_HEALTH_LICENSE_GRACE_WORDS: string = translationKey(
  "The OneUptime Enterprise license is in its grace period and expires in {{expiresIn}}.",
);

// Variant wording for an Enterprise license expiring within the warning window.
export const INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS: string =
  translationKey("The OneUptime Enterprise license expires in {{expiresIn}}.");

// Variant wording for a messaging channel failing since a time it knows ({{since}}, #12951).
export const INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS: string =
  translationKey(
    "{{channel}} notifications have been failing since {{since}}: {{error}}",
  );

/*
 * Variant wording for a messaging channel whose credentials were refused
 * when they were last checked, without sending ({{checkedAt}}, #12949).
 */
export const INSTALLATION_HEALTH_MESSAGING_CHANNEL_CREDENTIALS_REFUSED_WORDS: string =
  translationKey(
    "{{channel}} refused this server's credentials when they were checked on {{checkedAt}}: {{error}}",
  );

/*
 * The live updates connections the App servers refused (#12776), when one
 * reason is behind most of them: a proxy that drops WebSockets' Upgrade
 * header, or a load balancer that sends long-polling requests to any App
 * server.
 */
export const INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS: Readonly<{
  upgradeNotForwarded: { words: string; fix: string };
  unknownSession: { words: string; fix: string };
}> = {
  upgradeNotForwarded: {
    words: translationKey(
      "{{connections}} to {{path}} failed in the last hour, most of them WebSocket requests that reached OneUptime without their Upgrade header: a proxy in front of OneUptime does not forward WebSocket connections, so browsers fall back to long-polling.",
    ),
    fix: translationKey(
      "Have the proxy forward the Upgrade and Connection headers for {{path}}, as the proxy guide shows.",
    ),
  },
  unknownSession: {
    words: translationKey(
      "{{connections}} to {{path}} failed in the last hour, most of them long-polling requests that reached an App server other than the one that opened them: a load balancer in front of OneUptime does not keep each page on one App server.",
    ),
    fix: translationKey(
      "Turn on sticky sessions for {{path}} on the load balancer, or let WebSocket connections through it, so pages do not need long-polling.",
    ),
  },
};

/*
 * A host the Network check found something wrong with (#12778), titled by
 * the feature it is for.
 */
export const INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES: Readonly<
  Record<NetworkCheckService, string>
> = {
  [NetworkCheckService.Email]: translationKey("Email"),
  [NetworkCheckService.SmsAndCalls]: translationKey("SMS and calls"),
  [NetworkCheckService.WhatsApp]: translationKey("WhatsApp"),
  [NetworkCheckService.Telegram]: translationKey("Telegram"),
  [NetworkCheckService.Slack]: translationKey("Slack"),
  [NetworkCheckService.MicrosoftTeams]: translationKey("Microsoft Teams"),
  [NetworkCheckService.Certificates]: translationKey("Let's Encrypt"),
  [NetworkCheckService.Updates]: translationKey("Update check"),
  [NetworkCheckService.Ai]: translationKey("LLM provider"),
  [NetworkCheckService.License]: translationKey("License server"),
  // Admin > Health > Network & domains asks these too (#12982).
  [NetworkCheckService.CheckIn]: translationKey("Check-in with oneuptime.com"),
  [NetworkCheckService.Push]: translationKey("Mobile app push notifications"),
};

/*
 * What the Network check found, by what happened (#12778): the words of a
 * connection refused, dropped, with no route or failed otherwise, of a
 * TLS handshake that failed with no certificate to show, and of names
 * that do not resolve when no resolver could be read; the fix of SMTP,
 * which never goes through an outbound proxy.
 */
export const INSTALLATION_HEALTH_NETWORK_WORDS: Readonly<{
  refused: string;
  timedOut: string;
  noRoute: string;
  directFix: string;
  tlsHandshake: { words: string; fix: string };
  dnsWithoutResolvers: { words: string; fix: string };
}> = {
  refused: translationKey(
    "OneUptime could not connect to {{host}} on port {{port}}: the connection was refused.",
  ),
  timedOut: translationKey(
    "OneUptime could not connect to {{host}} on port {{port}}: nothing answered in time, as when a firewall drops the connection.",
  ),
  noRoute: translationKey(
    "OneUptime could not connect to {{host}} on port {{port}}: this server has no network route to it.",
  ),
  directFix: translationKey(
    "Allow OneUptime's server to connect to {{host}} on port {{port}} in the firewall, the security group or the Kubernetes NetworkPolicy: email over SMTP never goes through an outbound proxy.",
  ),
  tlsHandshake: {
    words: translationKey(
      "OneUptime reached {{host}} on port {{port}}, but the TLS handshake failed ({{error}}).",
    ),
    fix: translationKey(
      "Check that {{host}} speaks TLS on port {{port}}, and that nothing on this network interrupts the connection.",
    ),
  },
  dnsWithoutResolvers: {
    words: translationKey(
      "The DNS servers this server uses gave no address for {{hosts}}, so OneUptime cannot connect there.",
    ),
    fix: translationKey(
      "Check that the DNS servers OneUptime's containers ask, in /etc/resolv.conf, can resolve {{hosts}}.",
    ),
  },
};

/*
 * Variant wording for a failing custom channel that pages everyone
 * (#12943): every member's on-call rules page through it, and it is the
 * fallback, so on-call pages may reach nobody - something to fix.
 */
export const INSTALLATION_HEALTH_CUSTOM_CHANNEL_PAGES_EVERYONE_WORDS: string =
  translationKey(
    "Custom channel {{name}} pages everyone, and its pages have failed since {{since}} ({{reason}}), so on-call pages may reach nobody.",
  );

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
  /*
   * Lines under the words, as written elsewhere and never translated: the
   * breaking changes of the releases in between (#12885). Left out when
   * there are none, and by a server from before them.
   */
  details?: Array<string> | undefined;
  // Where it is fixed: an Admin Dashboard page, a guide in the docs.
  adminPath: string | null;
  guidePath: string | null;
  /*
   * Pages of its own, shown as their text is written: each setting's row
   * in Settings > Configuration a finding names (#12880). Left out by a
   * server from before them.
   */
  links?: Array<InstallationHealthLink> | undefined;
  /*
   * The fix OneUptime applies itself, when a master admin presses it
   * (#12802, InstallationHealthActions): offered by the server that serves
   * the Admin Dashboard, where it can run it. Left out when there is none.
   */
  action?: InstallationHealthAction | undefined;
  // `words` and `fix` filled, for a terminal.
  sentence: string;
  fixSentence: string | null;
}

// An Admin Dashboard page a finding links, named as it is written.
export interface InstallationHealthLink {
  text: string;
  adminPath: string;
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
  /*
   * How the Helm chart runs the probe, when every copy heard from lately
   * says the same (getProbeHelmDeployment, #12962): its values and its
   * autoscaler, so its fix names those. Null when its copies say it is not
   * the chart's - Docker Compose's, by configEnvPrefix, or run by hand -
   * left out when none was heard from, and by a reader that does not ask.
   */
  helm?: ProbeHelmDeploymentRunning | null | undefined;
}

// Valkey INFO snapshot evaluated by the doctor (primary or dedicated queue instance).
export interface InstallationHealthValkeySnapshot {
  usedMemoryInBytes?: number | null | undefined;
  maxMemoryInBytes?: number | null | undefined;
  maxMemoryPolicy?: string | null | undefined;
  evictedKeys?: number | null | undefined;
  rejectedConnections?: number | null | undefined;
  /*
   * How long it has run (uptime_in_seconds), which run it is (run_id), and
   * what evictedKeys and rejectedConnections grew by lately, from the
   * readings each Valkey keeps (ValkeyCounterHistory, #12769): null with no
   * earlier reading of this run. Its findings speak of those, not of the
   * totals since it started. Left out by an older reader, whose totals are
   * judged as before.
   */
  uptimeInSeconds?: number | null | undefined;
  runId?: string | null | undefined;
  counterWindow?: ValkeyCounterWindow | null | undefined;
  rdbLastBgsaveStatus?: string | null | undefined;
  isAofEnabled?: boolean | null | undefined;
  aofLastWriteStatus?: string | null | undefined;
  aofLastBgrewriteStatus?: string | null | undefined;
}

// PostgreSQL saturation, lock-wait, wraparound, replica and session-setting signals.
export interface InstallationHealthPostgresSnapshot {
  activeConnections?: number | null | undefined;
  // Every role's backends (pg_stat_database.numbackends, #12770).
  totalConnections?: number | null | undefined;
  maxConnections?: number | null | undefined;
  /*
   * max_connections less the slots reserved for superusers (#12770): what
   * the connections in use are a share of. Left out by an older reader:
   * max_connections then.
   */
  usableConnections?: number | null | undefined;
  /*
   * The lock waits that last, and the session they wait for (#12780). Left
   * out by an older reader, whose counts of the waits of a moment, advisory
   * ones too, are no longer judged.
   */
  lockWaits?: InstallationHealthPostgresLockWaits | null | undefined;
  /*
   * What holds back vacuum - the oldest transaction, the oldest snapshot,
   * the oldest prepared transaction and the slot holding it back most -
   * and the table with the most dead rows vacuum has not cleaned (#12771).
   * Left out by an older reader.
   */
  vacuumHolders?: InstallationHealthPostgresVacuumHolders | null | undefined;
  bloatedTable?: InstallationHealthPostgresBloatedTable | null | undefined;
  maxXidAge?: number | null | undefined;
  // The largest multixact ID age, judged as transaction ID age is (#12770).
  maxMultiXactIdAge?: number | null | undefined;
  /*
   * PostgreSQL's volume and what fills it, where the install tells its
   * size, and the replication slot nothing uses that keeps the most WAL
   * (#12766). Left out by an older reader.
   */
  disk?: InstallationHealthPostgresDisk | null | undefined;
  idleSlot?: InstallationHealthPostgresIdleSlot | null | undefined;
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
  // The parts of it that could not be read, and why (#12759): those checks did not run.
  unread?: Array<string> | undefined;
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
  // The parts of it that could not be read, and why (#12759): those checks did not run.
  unread?: Array<string> | undefined;
  /*
   * Read-only tables, the distributed insert queue and the Keeper session
   * (#12765, Types/AnalyticsDatabase/ClickhouseReplicationHealth). Null
   * when it could not be read; left out by a server from before them.
   */
  replicas?: ClickhouseReplicasState | null | undefined;
  distributionQueue?: ClickhouseDistributionQueueState | null | undefined;
  keeper?: ClickhouseKeeperState | null | undefined;
  // The inserts ClickHouse refused of late, by table (Server/Utils/Telemetry/TelemetryInsertRefusals).
  insertRefusals?: Array<ClickhouseInsertRefusal> | null | undefined;
  /*
   * The telemetry kept past its retention (#12779,
   * Types/AnalyticsDatabase/ClickhouseRetention). Null when it could not be
   * read; left out by a server from before it.
   */
  retention?: ClickhouseRetentionBacklog | null | undefined;
}

/*
 * The runtime checks' words when they apply to some of the server's
 * processes, not all (#12772): {{processes}} names them, "worker
 * (oneuptime-worker-1)".
 */
export const INSTALLATION_HEALTH_PROCESS_CONFIG_WORDS: Readonly<{
  tlsBypass: string;
  shippedEncryptionSecret: string;
}> = {
  tlsBypass: translationKey(
    "NODE_TLS_REJECT_UNAUTHORIZED=0 disables TLS certificate verification for all outbound HTTPS connections of these processes: {{processes}}.",
  ),
  shippedEncryptionSecret: translationKey(
    "ENCRYPTION_SECRET is still unset or set to a placeholder shipped in the repository in these processes: {{processes}}. What they encrypt uses a public key.",
  ),
};

// The connected global probes and the release each last reported (#12772).
export interface InstallationHealthGlobalProbeReleases {
  // When they were read: the finding's now.
  checkedAt: string;
  // How the server was installed (ServerInstallKind), for the fix.
  installKind: string;
  probes: Array<GlobalProbeReleaseRead>;
}

// A private proxy IP shared by multiple signed-in users.
export interface InstallationHealthSharedVisitorAddress {
  address: string;
  people: number;
}

// Runtime security and environment variable traps.
export interface InstallationHealthRuntimeConfig {
  isTlsVerifyDisabled?: boolean | undefined;
  /*
   * The file of certificate authorities NODE_EXTRA_CA_CERTS names (#12974):
   * each one's subject and expiry. Left out where none is named, and by a
   * server from before it.
   */
  trustedCaCertificates?: InstallationHealthTrustedCaCertificates | undefined;
  /*
   * PostgreSQL reached over TLS without checking its certificate
   * (DATABASE_SSL_REJECT_UNAUTHORIZED not true, #12856). Left out by a
   * server from before it.
   */
  isDatabaseTlsUnverified?: boolean | undefined;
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

/*
 * An ACME TLS certificate for the server's primary HOST that is expired,
 * expiring soon, failing renewal, or never issued. Tenant custom domains
 * (status pages, dashboards, forms) belong to their projects, whose Setup
 * health says what is wrong with them, never to the master admin
 * installation health dashboard (#13012): the reader reads HOST's alone
 * (readPrimaryHostTlsCertificateIssues).
 */
export interface InstallationHealthTlsCertificateIssue {
  domain: string;
  // not_issued: HOST's first certificate, never issued (#12970).
  status: "expired" | "expiring_soon" | "healthy" | "not_issued";
  daysUntilExpiry: number;
  recentOrderFailures: number;
  lastOrderError?: string | null | undefined;
  /*
   * HOST's own certificate (true). One that says it is a project's custom
   * domain (false) is left out of every finding (#13012). A reader from
   * before #12969 leaves it out.
   */
  isPrimaryHost?: boolean | undefined;
  /*
   * What OneUptime read in its last failed order
   * (CertificateOrderFailureCause, #12969), which picks HOST's fix.
   */
  lastOrderCause?: string | null | undefined;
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
  // Since when it fails, ISO (#12951). Left out by a server from before it.
  failingSince?: string | null | undefined;
  /*
   * Failing because the credentials were refused when they were last
   * checked, and when that was, ISO (#12949). Left out by a server from
   * before it.
   */
  isCredentialsRefused?: boolean | undefined;
  credentialsCheckedAt?: string | null | undefined;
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
  /*
   * The version each datastore that answers says it runs (#12893,
   * DatastoreVersionHealth). Left out by a reader that does not ask.
   */
  datastoreVersions?: InstallationHealthDatastoreVersions | null | undefined;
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
  /*
   * An upgrade to a newer release than this server runs that has not
   * finished (#12883), from what that release's migrations recorded: being
   * applied, stopped, or failed. Null or left out when there is none, and
   * by a reader that does not ask.
   */
  upgrade?: InstallationHealthUpgrade | null | undefined;
  /*
   * What the latest ClickHouse schema sync could not do, and the startup
   * migrations that failed and have not run since (#12891), read with the
   * migrations. Left out when there is nothing to say, and by a reader that
   * does not ask.
   */
  clickhouseSchema?: InstallationHealthClickhouseSchema | null | undefined;
  startupMigrationFailures?:
    | Array<InstallationHealthStartupMigrationFailure>
    | undefined;
  clickhouseDisks: Array<{
    name: string;
    freeInBytes: number;
    totalInBytes: number;
    /*
     * When it fills (#12799, InstanceCapacityForecast). Null when it could
     * not be read; left out by a reader that does not ask.
     */
    forecast?: InstanceCapacityForecast | null | undefined;
  }>;
  // Each queue's waiting jobs, and whether a server works it (#12927).
  queues: Array<InstallationHealthQueue>;
  /*
   * Who works the queues on this install, for the fixes (#12927). Left out
   * by a reader that does not ask: the catalogue's fixes then.
   */
  queueWorkers?: InstallationHealthQueueWorkers | null | undefined;
  /*
   * Whether the server runs the Enterprise Edition, whose OneUptime Health
   * has the Background Queues page the queues' findings link to (#12932).
   * Left out by a reader that does not ask: they link to it then.
   */
  isEnterpriseEdition?: boolean | undefined;
  /*
   * OneUptime's own checks that are late (#12927). Null when they could not
   * be read; left out by a reader that does not ask.
   */
  ownChecks?: InstallationHealthOwnChecks | null | undefined;
  /*
   * The scheduled jobs that do not run, keep failing or are skipped
   * (#12929, ScheduledJobsHealth). Null when the records of their runs
   * could not be read; left out by a reader that does not ask.
   */
  scheduledJobs?: InstallationHealthScheduledJobs | null | undefined;
  /*
   * The heartbeat someone outside watches (#12784): null on a server that
   * sends none, or while it could not be read; left out by a reader that
   * does not ask.
   */
  selfHeartbeat?: InstallationHealthSelfHeartbeat | null | undefined;
  /*
   * The scheduled doctor's last reports, from the host and the cluster, as
   * OneUptime Health says them now (#12820, HostChecksUtil.getFacts): none
   * on a server no doctor reports to. Null while they could not be read;
   * left out by a reader that does not ask.
   */
  hostChecks?: Array<HostChecksFact> | null | undefined;
  /*
   * Every server process, its restarts and its failed boots, from what each
   * writes to Valkey (#12763, ProcessRegistry). Null or left out when they
   * were not read: nothing is said of them then, and the server's reads
   * name the check as one that could not run (#12759). Left out by a reader
   * that does not ask.
   */
  processes?: ProcessFleet | null | undefined;
  /*
   * How long each queue's oldest waiting job has waited, every queue
   * (QueueBacklog, #12931): what the QueueBacklog finding judges a queue
   * by. Null when they could not be read; left out by a reader that does
   * not ask. Either way, the count above judges them, as before.
   */
  queueWaits?: Array<QueueWaitReading> | null | undefined;
  /*
   * How long a telemetry batch's body waits in Valkey for its job: a
   * Telemetry queue whose oldest batch waited longer is losing telemetry,
   * and its finding says so (#12768). Left out:
   * TELEMETRY_BODY_LIFETIME_SECONDS.
   */
  telemetryBodyLifetimeSeconds?: number | undefined;
  /*
   * Who runs the background jobs on this server, the app or workers apart
   * from it (readQueueJobsRunBy, #12931): the QueueBacklog finding's fix
   * names that one's setting. Left out: a fix that names neither.
   */
  queueJobsRunBy?: QueueJobsRunBy | undefined;
  /*
   * When OneUptime was not receiving, and the telemetry it accepted and
   * lost, over the last day (#12761, ReceivingHistory). Null when it could
   * not be read; left out by a reader that does not ask, and while
   * PostgreSQL does not answer.
   */
  receivingHistory?: ReceivingHistory | null | undefined;
  /*
   * What the processes that take telemetry refuse now for the telemetry
   * queue's sake, added up (#12764, TelemetryIngestRefusals). Null when it
   * could not be read; left out by a reader that does not ask, and while
   * Valkey does not answer.
   */
  telemetryIngestRefusals?: TelemetryIngestRefusals | null | undefined;
  /*
   * The clock of each datastore that answers against the app's that
   * checked (#12781, ClockSkew). Null when they could not be read; left out
   * by a reader that does not ask, and while no datastore answers.
   */
  clockReadings?: Array<ClockReading> | null | undefined;
  /*
   * The global probes that are behind - their monitors checked, or their
   * network devices polled, later than their interval (#9488, #9499) - each
   * with since when and on what (ProbeBehind). Empty when none is; null
   * when it could not be read; left out by a reader that does not ask.
   */
  globalProbesBehind?: Array<InstallationHealthProbeBehind> | null | undefined;
  /*
   * The global probes that stopped reporting, with what each leaves of its
   * monitors, and those that report (#12953, GlobalProbesDisconnected).
   * Null when they could not be read; left out by a reader that does not
   * ask.
   */
  globalProbesDisconnected?: GlobalProbesDisconnected | null | undefined;
  /*
   * The App replicas in an episode of refusing the probes their work
   * (#11323, ProbeSchedulingFleetMetrics.readWorkRefusals). Null when they
   * could not be read; left out by a reader that does not ask.
   */
  probeWorkRefusals?: ProbeWorkRefusals | null | undefined;
  /*
   * The global Runners, each one's last heartbeat, and when silence starts
   * (#12963, GlobalRunnerHeartbeats): none while Runbooks and Code are both
   * switched off. Null when they could not be read; left out by a reader
   * that does not ask.
   */
  globalRunners?: GlobalRunnerHeartbeats | null | undefined;
  /*
   * Per-replica probe self-diagnostics reported on POST /alive (#12026).
   * Null when unreadable; left out by a reader that does not ask.
   */
  probeFleetDiagnostics?: ProbeFleetDiagnosticsSummary | null | undefined;
  /*
   * The connected global probes and the release each last reported
   * (#12772), for whether one runs another release than this server. Null
   * when they could not be read; left out by a reader that does not ask.
   */
  globalProbeReleases?:
    | InstallationHealthGlobalProbeReleases
    | null
    | undefined;
  sharedVisitorAddresses?:
    | Array<InstallationHealthSharedVisitorAddress>
    | null
    | undefined;
  /*
   * Where the Admin Dashboard that asks was opened, when HOST and
   * HTTP_PROTOCOL make OneUptime's links point elsewhere (#12777,
   * OpenedAddress). Read for its GET only: left out for every other reader.
   */
  addressMismatch?: InstallationHealthAddressMismatch | null | undefined;
  /*
   * The live updates connections every App server refused in the last hour,
   * by why (#12776, RealtimeConnectionErrors). Null when Valkey could not
   * be read; left out by a reader that does not ask.
   */
  realtimeConnectionErrors?: RealtimeConnectionErrorCounts | null | undefined;
  /*
   * The live updates connections every App server accepted in the last
   * day, by the transport they opened on (#12976, RealtimeTransports). Null
   * when Valkey could not be read; left out by a reader that does not ask.
   */
  realtimeTransports?: RealtimeTransportCounts | null | undefined;
  /*
   * What the last address check found, while it is fresh (#12976,
   * AddressCheck): read for the proxy it named, whose fix the live updates
   * finding says. Null when none ran in the last day.
   */
  addressCheck?: AddressCheckResult | null | undefined;
  /*
   * What the last Network check found, while it is fresh (#12778,
   * NetworkCheck): an admin runs it, the doctor only reads it. Null when
   * none ran in the last day; left out by a reader that does not ask.
   */
  networkCheck?: NetworkCheckResult | null | undefined;
  runtimeConfig?: InstallationHealthRuntimeConfig | null | undefined;
  tlsCertificateIssues?:
    | Array<InstallationHealthTlsCertificateIssue>
    | null
    | undefined;
  /*
   * The certificate people get at HOST, read from the server itself
   * (#12970). Null when HTTP_PROTOCOL is not https, or it could not be
   * read; left out by a reader that does not ask.
   */
  servedCertificate?: ServedCertificateFact | null | undefined;
  enterpriseLicense?: InstallationHealthEnterpriseLicense | null | undefined;
  extendedSendingChannels?:
    | Array<InstallationHealthExtendedSendingChannel>
    | null
    | undefined;
  /*
   * Twilio's callbacks (#12940, TwilioCallbacks): those refused, as every
   * App server counts them in Valkey, and the SMS and calls of the last
   * day still waiting for theirs. Null when they could not be read; left
   * out by a reader that does not ask.
   */
  twilioCallbacks?: InstallationHealthTwilioCallbacks | null | undefined;
  /*
   * The custom notification channels that are on, and how their pages go
   * (#12943, CustomChannelHealthReader): null while custom channels are
   * not active, or when they could not be read; left out by a reader that
   * does not ask.
   */
  customChannels?: Array<CustomChannelHealthFact> | null | undefined;
  /*
   * How every project's on-call pages went in the last hour, as Valkey
   * counted them (#12948, NotificationDeliveryLedger): null when they
   * could not be read; left out by a reader that does not ask.
   */
  notificationDelivery?: NotificationDeliveryFacts | null | undefined;
  version: {
    current: string;
    latest: string | null;
    isUpdateAvailable: boolean;
    isUpdateCheckDisabled: boolean;
  };
  /*
   * What lies between this version and the latest (#12885), as the update
   * status says it: the breaking changes, a security advisory, how long a
   * newer release has been out. Null when there is nothing to say - the
   * check is off, or it could not be read - and left out by a reader that
   * does not ask: an update is then a warning, as before.
   */
  update?: InstallationHealthUpdate | null | undefined;
  // Null when it could not be read (PostgreSQL does not answer).
  serverSetup: ServerSetupChecklistAnswer | null;
  /*
   * Whether the Enterprise Edition's scheduled backups are on (#12897):
   * `npm start` then schedules no `npm run backup`. Null when it could not
   * be read, left out by a reader that does not ask.
   */
  areScheduledBackupsOn?: boolean | null | undefined;
  /*
   * What Admin Dashboard > Settings > Products reads (Server/Utils/
   * ServerProducts): null when it could not be read, left out by a reader
   * that does not ask.
   */
  serverProducts?: ServerProductsAnswer | null | undefined;
  /*
   * The checks that could not run, and why (#12759): a read that failed,
   * a part of one, or a datastore it needs that does not answer. Each fact
   * above is then its fallback, which says nothing. Left out by a reader
   * that does not say.
   */
  unchecked?: Array<InstallationHealthUncheckedFact> | undefined;
  /*
   * The datastores whose ping did not answer within its deadline (#12760):
   * each is not connected above, and is said as too slow. Left out while
   * none was.
   */
  slowPings?: Array<InstallationHealthSlowPing> | undefined;
  /*
   * Why each datastore that did not answer did not, where the doctor knows
   * (#12767). Left out while none failed so.
   */
  datastoreErrors?: Array<InstallationHealthDatastoreError> | undefined;
  /*
   * OneUptime's pool of PostgreSQL connections in the process that
   * answered, as the check began and as it ended (#12767). Left out by a
   * reader that does not read it.
   */
  postgresPool?: InstallationHealthPostgresPool | null | undefined;
  /*
   * Whether OneUptime reaches PostgreSQL through PgBouncer
   * (isPostgresBehindPgBouncer, #12913): its pools then hold PostgreSQL's
   * connections, and the PostgreSQL connections finding is theirs. Left
   * out: directly.
   */
  isBehindPgBouncer?: boolean | undefined;
  /*
   * The last write PostgreSQL refused for its full disk, while it is
   * remembered (PostgresDiskFullWrites, #12766). Left out by a reader that
   * does not read it, or while Valkey does not answer.
   */
  postgresDiskFullWrite?:
    | InstallationHealthPostgresDiskFullWrite
    | null
    | undefined;
  /*
   * How the server was installed (getServerInstallKind): a fix whose steps
   * differ by install names this one's only (InstallKindWords, #12793).
   * Left out, or Unknown, each such fix names both.
   */
  installKind?: ServerInstallKind | undefined;
  /*
   * The Helm chart's migrate Job, while it runs the migrations
   * (Server/Utils/ServerSetup/MigrateJob, #12889): on Kubernetes the
   * migration fixes then run it again. Null when the server migrates as it
   * starts; left out by a reader that does not ask.
   */
  migrateJob?: InstallationHealthMigrateJob | null | undefined;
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
  // The checks that ran, every part of them.
  checked: Array<InstallationHealthCheck>;
  /*
   * The checks that could not run, and why (#12759): while one is listed,
   * no reader says everything looks right. Left out by a server older than
   * the list, whose readers cannot tell.
   */
  unchecked?: Array<InstallationHealthUnchecked> | undefined;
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
   * The scheduled doctor's last report from the host and from the cluster
   * (#12820), for the card's line above what each saw: when it came, how
   * often it is due, and whether reports stopped. Left out where no doctor
   * reports, and by an older server.
   */
  hostChecks?: Array<InstallationHealthHostChecksLine> | undefined;
  /*
   * Whether the Enterprise Edition's scheduled backups are on (#12897):
   * `npm start` reads it, and schedules no `npm run backup` while they
   * are. Null when it could not be read; left out by an older server.
   */
  areScheduledBackupsOn?: boolean | null | undefined;
  /*
   * A proof this installation answers at its custom-domain-readiness
   * address (CustomDomainServerReadiness): `npm run doctor` asks HOST for
   * it from outside the containers, to tell this OneUptime from another
   * server. Only the answer to the POST, which the cluster key opens,
   * carries one: null in the Admin Dashboard's answer to its GET.
   */
  addressProof: string | null;
  checkedAt: string;
  /*
   * How the server was installed, which its fixes are worded for
   * (#12793). Left out by a server older than this field.
   */
  installKind?: ServerInstallKind | undefined;
}

const GIGABYTE: number = 1000 * 1000 * 1000;

// A finding's lines under its words, read back at most, and each one's length.
const MAX_FINDING_DETAILS: number = 50;
const MAX_FINDING_DETAIL_LENGTH: number = 600;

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

/*
 * The longest finding id an answer is read with, and the record of what
 * needed attention keeps (#13110): its key column's length. An id that
 * names a domain (253 characters at most) or a host the install chose
 * fits whole, so its open period is found and no two share one id.
 */
export const INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH: number =
  ColumnLength.LongText;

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
    details?: Array<string> | undefined;
    adminPath?: string | null | undefined;
    guidePath?: string | null | undefined;
    links?: Array<InstallationHealthLink> | undefined;
    action?: InstallationHealthAction | undefined;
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
      // Its catalogue entry's guide, unless it names its own (#12794).
      guidePath:
        data.guidePath === undefined
          ? InstallationHealthUtil.getGuide(data.id, undefined)
          : data.guidePath || null,
      sentence: fillTemplate(data.words, values),
      fixSentence: data.fix ? fillTemplate(data.fix, values) : null,
    };

    if (data.plurals && Object.keys(data.plurals).length > 0) {
      finding.plurals = data.plurals;
    }

    if (data.times && Object.keys(data.times).length > 0) {
      finding.times = data.times;
    }

    if (data.details && data.details.length > 0) {
      finding.details = data.details;
    }

    if (data.links && data.links.length > 0) {
      finding.links = data.links;
    }

    if (data.action) {
      finding.action = data.action;
    }

    return finding;
  }

  /*
   * A finding of the catalogue. Handed the install kind (facts.installKind),
   * its fix is this install's when its entry has one (getFix).
   */
  private static ofCatalogue(data: {
    id: InstallationHealthFindingId;
    level: InstallationHealthLevel;
    values?: Record<string, string> | undefined;
    plurals?: Record<string, InstallationHealthPlural> | undefined;
    times?: Record<string, string> | undefined;
    adminPath?: string | null | undefined;
    guidePath?: string | null | undefined;
    installKind?: ServerInstallKind | undefined;
    links?: Array<InstallationHealthLink> | undefined;
  }): InstallationHealthFinding {
    const words: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[data.id];

    return InstallationHealthUtil.finding({
      id: data.id,
      level: data.level,
      title: words.title,
      words: words.words,
      fix: InstallationHealthUtil.getFix(data.id, data.installKind),
      values: data.values,
      plurals: data.plurals,
      times: data.times,
      adminPath: data.adminPath,
      guidePath:
        data.guidePath === undefined
          ? InstallationHealthUtil.getGuide(data.id, data.installKind)
          : data.guidePath,
      links: data.links,
    });
  }

  /*
   * A finding's fix for this install: its own on Docker Compose or on
   * Kubernetes when its entry has one (`fixOn`), otherwise the one that
   * names both (InstallKindWords, #12793).
   */
  public static getFix(
    id: InstallationHealthFindingId,
    installKind: ServerInstallKind | null | undefined,
  ): string {
    return getInstallKindWords({
      installKind: installKind,
      both: INSTALLATION_HEALTH_WORDS[id].fix,
      byInstallKind: INSTALLATION_HEALTH_WORDS[id].fixOn,
    });
  }

  /*
   * A finding's guide for this install (#12794): its own on Docker Compose
   * or on Kubernetes when its entry has one (`guideOn`), otherwise the one
   * that covers both. A finding that is one of many of its kind
   * ("queue-backlog-<queue>") has its kind's guide; one that is no kind of
   * the catalogue, a step of the server setup checklist, has none.
   */
  public static getGuide(
    id: string,
    installKind: ServerInstallKind | null | undefined,
  ): string | null {
    const kind: InstallationHealthFindingId | null =
      InstallationHealthUtil.getCatalogueId(id);

    if (!kind) {
      return null;
    }

    return getInstallKindWords({
      installKind: installKind,
      both: INSTALLATION_HEALTH_WORDS[kind].guide,
      byInstallKind: INSTALLATION_HEALTH_WORDS[kind].guideOn,
    });
  }

  /*
   * The catalogue entry a finding is of: the longest id it is, or starts
   * with followed by "-", so "valkey-memory-queue" is a "valkey-memory".
   */
  public static getCatalogueId(id: string): InstallationHealthFindingId | null {
    let found: InstallationHealthFindingId | null = null;

    for (const candidate of Object.values(InstallationHealthFindingId)) {
      if (
        (id === candidate || id.startsWith(`${candidate}-`)) &&
        (!found || candidate.length > found.length)
      ) {
        found = candidate;
      }
    }

    return found;
  }

  // The datastores: each one that does not answer is something to fix.
  public static datastoreFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const findings: Array<InstallationHealthFinding> = [];
    const datastores: Array<{
      id: InstallationHealthFindingId;
      check: InstallationHealthCheck;
      isConnected: boolean;
      adminPath: string;
    }> = [
      {
        id: InstallationHealthFindingId.Postgres,
        check: InstallationHealthCheck.Postgres,
        isConnected: facts.isPostgresConnected,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
      },
      {
        id: InstallationHealthFindingId.Clickhouse,
        check: InstallationHealthCheck.Clickhouse,
        isConnected: facts.isClickhouseConnected,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
      },
      {
        id: InstallationHealthFindingId.Valkey,
        check: InstallationHealthCheck.Valkey,
        isConnected: facts.isValkeyConnected,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
      },
    ];

    if (facts.isQueueValkeySeparate && facts.isQueueValkeyConnected === false) {
      datastores.push({
        id: InstallationHealthFindingId.QueueValkey,
        check: InstallationHealthCheck.QueueValkey,
        isConnected: false,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
      });
    }

    for (const datastore of datastores) {
      if (!datastore.isConnected) {
        // PostgreSQL stopped by its full disk, as a refused write says (#12766).
        const stoppedByDisk: InstallationHealthFinding | null =
          datastore.id === InstallationHealthFindingId.Postgres
            ? InstallationHealthUtil.postgresStoppedByDiskFinding(facts)
            : null;

        if (stoppedByDisk) {
          findings.push(stoppedByDisk);
          continue;
        }

        // Why it did not answer, where the doctor knows (#12767).
        const errorFinding: InstallationHealthFinding | null =
          InstallationHealthUtil.datastoreErrorFinding(facts, datastore);

        if (errorFinding) {
          findings.push(errorFinding);
          continue;
        }

        // One that took too long to answer its ping is said so (#12760).
        const slowPing: InstallationHealthSlowPing | undefined = (
          facts.slowPings || []
        ).find((ping: InstallationHealthSlowPing): boolean => {
          return ping.check === datastore.check;
        });

        findings.push(
          slowPing
            ? InstallationHealthUtil.finding({
                id: datastore.id,
                level: InstallationHealthLevel.Fix,
                title: INSTALLATION_HEALTH_WORDS[datastore.id].title,
                words: INSTALLATION_HEALTH_SLOW_PING_WORDS.words,
                fix: INSTALLATION_HEALTH_SLOW_PING_WORDS.fix,
                values: {
                  datastore: INSTALLATION_HEALTH_WORDS[datastore.id].title,
                },
                plurals: {
                  seconds: {
                    count: slowPing.seconds,
                    ...INSTALLATION_HEALTH_SECONDS,
                  },
                },
                adminPath: datastore.adminPath,
              })
            : InstallationHealthUtil.ofCatalogue({
                id: datastore.id,
                level: InstallationHealthLevel.Fix,
                adminPath: datastore.adminPath,
              }),
        );
      }
    }

    // OneUptime's pool, full while PostgreSQL answers (#12767).
    const poolFinding: InstallationHealthFinding | null =
      InstallationHealthUtil.postgresPoolFinding(facts);

    if (poolFinding) {
      findings.push(poolFinding);
    }

    return findings;
  }

  /*
   * A datastore's finding when the doctor knows why its ping failed
   * (#12767): what happened, with its error's first line, and the fix for
   * that reason on this install. Still something to fix, whatever the
   * reason. Null when the doctor does not know.
   */
  private static datastoreErrorFinding(
    facts: InstallationHealthFacts,
    datastore: {
      id: InstallationHealthFindingId;
      check: InstallationHealthCheck;
      adminPath: string;
    },
  ): InstallationHealthFinding | null {
    const pinged: Partial<
      Record<InstallationHealthCheck, InstallationHealthPingedDatastore>
    > = {
      [InstallationHealthCheck.Postgres]:
        InstallationHealthPingedDatastore.Postgres,
      [InstallationHealthCheck.Clickhouse]:
        InstallationHealthPingedDatastore.Clickhouse,
      [InstallationHealthCheck.Valkey]:
        InstallationHealthPingedDatastore.Valkey,
    };
    const error: InstallationHealthDatastoreError | undefined = (
      facts.datastoreErrors || []
    ).find((entry: InstallationHealthDatastoreError): boolean => {
      return entry.check === datastore.check;
    });
    const name: string = INSTALLATION_HEALTH_WORDS[datastore.id].title;
    const verdict: InstallationHealthDatastoreErrorVerdict | null =
      error && pinged[datastore.check]
        ? DatastoreErrorsUtil.getVerdict({
            datastore: pinged[datastore.check]!,
            name: name,
            kind: DatastoreErrorsUtil.readKind(error.kind),
            error: typeof error.error === "string" ? error.error : "",
            installKind: facts.installKind,
            unknownFix: InstallationHealthUtil.getFix(
              datastore.id,
              facts.installKind,
            ),
            pool: facts.postgresPool,
          })
        : null;

    if (!verdict) {
      return null;
    }

    return InstallationHealthUtil.finding({
      id: datastore.id,
      level: InstallationHealthLevel.Fix,
      title: name,
      words: verdict.words,
      fix: verdict.fix,
      values: verdict.values,
      adminPath: datastore.adminPath,
    });
  }

  /*
   * OneUptime's pool was full as the check began and as it ended, while
   * PostgreSQL answers (#12767): worth a look, at what holds its
   * connections. Said with how long a new query, the check's own, waited for
   * one, in whole seconds as long as it may have been ("up to"): Node said
   * how many queries waited, which the server's pool does not count (#15684).
   * A pool full while the ping waits past its deadline is PostgreSQL's own
   * finding (datastoreErrorFinding).
   */
  private static postgresPoolFinding(
    facts: InstallationHealthFacts,
  ): InstallationHealthFinding | null {
    const pool: InstallationHealthPostgresPool | null | undefined =
      facts.postgresPool;

    if (!facts.isPostgresConnected || !pool || !isPostgresPoolExhausted(pool)) {
      return null;
    }

    return InstallationHealthUtil.ofCatalogue({
      id: InstallationHealthFindingId.PostgresPoolExhausted,
      level: InstallationHealthLevel.Warn,
      values: {
        max: String(
          typeof pool.max === "number" && pool.max > 0 ? pool.max : pool.total,
        ),
      },
      plurals: {
        waited: {
          count: Math.max(1, Math.ceil(Math.max(0, pool.waitedInMs) / 1000)),
          ...INSTALLATION_HEALTH_SECONDS,
        },
      },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
      installKind: facts.installKind,
    });
  }

  /*
   * The checks whose own read failed, or that some ClickHouse replicas did
   * not answer (#12759): worth a look, each with why. A check left out for
   * a datastore that does not answer, or for Valkey not listing its
   * connections, is not one: the answer's `unchecked` names it.
   */
  public static uncheckedFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    return InstallationHealthUtil.oneEachCheck(facts.unchecked || [])
      .filter((entry: InstallationHealthUncheckedFact): boolean => {
        return (
          entry.reason === InstallationHealthUncheckedReason.Failed ||
          entry.reason ===
            InstallationHealthUncheckedReason.ReplicasUnanswered ||
          entry.reason === InstallationHealthUncheckedReason.TimedOut
        );
      })
      .map(
        (entry: InstallationHealthUncheckedFact): InstallationHealthFinding => {
          const unchecked: InstallationHealthUnchecked =
            InstallationHealthUtil.uncheckedOf(entry);

          return InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.Unchecked}-${entry.check}`,
            level: InstallationHealthLevel.Warn,
            title: unchecked.title,
            words: unchecked.words,
            fix:
              entry.reason ===
              InstallationHealthUncheckedReason.ReplicasUnanswered
                ? INSTALLATION_HEALTH_UNCHECKED_FIX.replicasUnanswered
                : entry.reason === InstallationHealthUncheckedReason.TimedOut
                  ? INSTALLATION_HEALTH_UNCHECKED_FIX.timedOut
                  : INSTALLATION_HEALTH_UNCHECKED_FIX.failed,
            values: unchecked.values,
            plurals: unchecked.plurals,
            adminPath:
              INSTALLATION_HEALTH_CHECK_ADMIN_PATHS[entry.check] || null,
          });
        },
      );
  }

  /*
   * The words of a Valkey count told as recent (#12769): over its window,
   * with its total since Valkey started, or its catalogue's words of the
   * total for a reader that says no uptime.
   */
  private static valkeyCountedWords(data: {
    instance: string;
    counted: ValkeyRecentCount;
    words: string;
    lately: string;
  }): {
    words: string;
    values: Record<string, string>;
    plurals?: Record<string, InstallationHealthPlural> | undefined;
  } {
    if (data.counted.seconds === null) {
      return {
        words: data.words,
        values: { instance: data.instance, count: String(data.counted.count) },
      };
    }

    const window: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
      data.counted.seconds * 1000,
    );

    return {
      words: data.lately,
      values: {
        instance: data.instance,
        count: String(data.counted.count),
        total: String(data.counted.total),
      },
      plurals: {
        window: {
          count: window.count,
          ...INSTALLATION_HEALTH_BEHIND_BY[window.unit],
        },
      },
    };
  }

  private static evaluateOneValkeySnapshot(data: {
    snapshot: InstallationHealthValkeySnapshot | null | undefined;
    instance: string;
    idSuffix: string;
    /*
     * For the Valkey that holds the telemetry queue: the share of its
     * memory from which telemetry is refused (#12764,
     * TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT). From there its memory
     * is something to fix, and says so. 0 or left out: not that Valkey, or
     * the refusal is off.
     */
    telemetryRefusePercent?: number | undefined;
    // How the server was installed, for a fix with an install's own words (#13059).
    installKind?: ServerInstallKind | null | undefined;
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
      // As the processes that take telemetry decide it: at the line or above.
      const refusePercent: number = data.telemetryRefusePercent || 0;
      const isRefusingTelemetry: boolean = isValkeyRefusingTelemetry({
        usedBytes: snapshot.usedMemoryInBytes,
        maxBytes: snapshot.maxMemoryInBytes,
        telemetryRefusePercent: refusePercent,
      });
      /*
       * OneUptime Health's one rule (#12768): worth a look where Capacity
       * says near the limit, something to fix where telemetry is refused.
       */
      const isFix: boolean = isValkeyMemoryAtFixLine({
        usedBytes: snapshot.usedMemoryInBytes,
        maxBytes: snapshot.maxMemoryInBytes,
        telemetryRefusePercent: refusePercent,
      });

      if (percent >= VALKEY_MEMORY_WARN_PERCENT || isFix) {
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyMemory];

        findings.push(
          InstallationHealthUtil.finding({
            id: findingId(InstallationHealthFindingId.ValkeyMemory),
            level: isFix
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
            title: words.title,
            words: isRefusingTelemetry
              ? VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS
              : words.words,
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
              ...(isRefusingTelemetry ? { limit: String(refusePercent) } : {}),
            },
            // Where its limits, trend and setting are, on every edition (#12768).
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.capacity,
          }),
        );
      }
    } else if (
      snapshot.maxMemoryInBytes === 0 &&
      typeof snapshot.usedMemoryInBytes === "number" &&
      Number.isFinite(snapshot.usedMemoryInBytes) &&
      snapshot.usedMemoryInBytes > 0
    ) {
      /*
       * No maxmemory, where INFO memory was read (a Valkey always uses
       * some): near its limit on Capacity, so worth a look here (#12768).
       */
      findings.push(
        InstallationHealthUtil.finding({
          id: findingId(InstallationHealthFindingId.ValkeyMemory),
          level: InstallationHealthLevel.Warn,
          title:
            INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyMemory]
              .title,
          words: INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.words,
          fix: getInstallKindWords({
            installKind: data.installKind,
            both: INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fix,
            byInstallKind: INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fixOn,
          }),
          values: {
            instance: data.instance,
            used: InstallationHealthUtil.formatBytes(
              snapshot.usedMemoryInBytes,
            ),
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.capacity,
        }),
      );
    }

    /*
     * What it evicted and refused lately, not since it started
     * (ValkeyCounters, #12769): these clear once it stops, with no restart
     * of Valkey.
     */
    const evicted: ValkeyRecentCount | null = ValkeyCountersUtil.getRecent({
      total: snapshot.evictedKeys,
      inWindow: snapshot.counterWindow?.evictedKeys,
      windowSeconds: snapshot.counterWindow?.seconds,
      uptimeInSeconds: snapshot.uptimeInSeconds,
    });

    if (evicted && evicted.count > 0) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyEvictions];

      findings.push(
        InstallationHealthUtil.finding({
          id: findingId(InstallationHealthFindingId.ValkeyEvictions),
          level: InstallationHealthLevel.Fix,
          title: words.title,
          ...InstallationHealthUtil.valkeyCountedWords({
            instance: data.instance,
            counted: evicted,
            words: words.words,
            lately: INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS.evicted,
          }),
          fix: words.fix,
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
        }),
      );
    }

    const refused: ValkeyRecentCount | null = ValkeyCountersUtil.getRecent({
      total: snapshot.rejectedConnections,
      inWindow: snapshot.counterWindow?.rejectedConnections,
      windowSeconds: snapshot.counterWindow?.seconds,
      uptimeInSeconds: snapshot.uptimeInSeconds,
    });

    if (refused && refused.count > 0) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ValkeyRejectedConnections
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: findingId(InstallationHealthFindingId.ValkeyRejectedConnections),
          level:
            refused.count >= VALKEY_REJECTED_CONNECTIONS_FIX_COUNT
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
          title: words.title,
          ...InstallationHealthUtil.valkeyCountedWords({
            instance: data.instance,
            counted: refused,
            words: words.words,
            lately: INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS.refused,
          }),
          fix: words.fix,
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
    // The Valkey that holds the telemetry queue: a separate queue Valkey's, else the one (#12764).
    const telemetryRefusePercent: number | undefined =
      facts.telemetryIngestRefusals?.valkeyMemoryLimitPercent;

    return [
      ...InstallationHealthUtil.evaluateOneValkeySnapshot({
        snapshot: facts.valkeyHealth,
        instance: "Valkey",
        idSuffix: "",
        telemetryRefusePercent: facts.isQueueValkeySeparate
          ? undefined
          : telemetryRefusePercent,
        installKind: facts.installKind,
      }),
      ...InstallationHealthUtil.evaluateOneValkeySnapshot({
        snapshot: facts.queueValkeyHealth,
        instance: "Queue Valkey",
        idSuffix: "-queue",
        telemetryRefusePercent: facts.isQueueValkeySeparate
          ? telemetryRefusePercent
          : undefined,
        installKind: facts.installKind,
      }),
      ...InstallationHealthUtil.valkeyRestartFindings(facts),
    ];
  }

  /*
   * A Valkey restarted in the last day (ValkeyRestart, #12773): when, and
   * whether it kept what it held. Worth a look either way: a restart no
   * one made has a reason, such as running out of memory.
   *
   * Each Valkey under its own id (#13097): valkey-restarted for the main
   * one, and valkey-restarted-queue for a queue Valkey of its own. The one
   * that holds the queues says whether the jobs queued in it were kept.
   * With a queue Valkey of its own, the main one holds no queued job: it
   * says what it lost instead - push notifications whose delivery is not
   * checked yet, locks, counts and caches - and to read its log, with no
   * append-only advice, which keeps queued jobs.
   */
  private static valkeyRestartFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const isSeparate: boolean = Boolean(facts.isQueueValkeySeparate);
    const findings: Array<InstallationHealthFinding> = [];

    const main: InstallationHealthFinding | null =
      InstallationHealthUtil.valkeyRestartFinding({
        facts: facts,
        snapshot: facts.valkeyHealth,
        id: InstallationHealthFindingId.ValkeyRestarted,
        instance: "Valkey",
        holds: isSeparate ? "cache" : "queues",
      });

    if (main) {
      findings.push(main);
    }

    if (isSeparate) {
      const queue: InstallationHealthFinding | null =
        InstallationHealthUtil.valkeyRestartFinding({
          facts: facts,
          snapshot: facts.queueValkeyHealth,
          id: `${InstallationHealthFindingId.ValkeyRestarted}-queue`,
          instance: "Queue Valkey",
          holds: "queues-of-its-own",
        });

      if (queue) {
        findings.push(queue);
      }
    }

    return findings;
  }

  /*
   * One Valkey's restart, in the words of what it holds: the queues
   * ("queues"), the queues on a Valkey of their own ("queues-of-its-own",
   * whose append-only file is its own configuration's, not
   * VALKEY_APPEND_ONLY's), or no queued job ("cache"). Null when it did not
   * restart in the last day, or that cannot be told.
   */
  private static valkeyRestartFinding(data: {
    facts: InstallationHealthFacts;
    snapshot: InstallationHealthValkeySnapshot | null | undefined;
    id: string;
    instance: string;
    holds: "queues" | "queues-of-its-own" | "cache";
  }): InstallationHealthFinding | null {
    const snapshot: InstallationHealthValkeySnapshot | null | undefined =
      data.snapshot;
    const restart: ValkeyRestart | null = ValkeyRestartUtil.getRestart({
      uptimeInSeconds: snapshot?.uptimeInSeconds,
      isAofEnabled: snapshot?.isAofEnabled,
      history: data.facts.receivingHistory,
      holdsQueues: data.holds !== "cache",
    });

    if (!restart) {
      return null;
    }

    const words: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyRestarted];
    let sentence: string = words.words;
    let fix: string = INSTALLATION_HEALTH_VALKEY_RESTARTED.keptFix;

    if (data.holds === "cache") {
      sentence = restart.isKept
        ? INSTALLATION_HEALTH_VALKEY_RESTARTED.cacheKept
        : INSTALLATION_HEALTH_VALKEY_RESTARTED.cache;
      fix = restart.isKept
        ? INSTALLATION_HEALTH_VALKEY_RESTARTED.keptFix
        : INSTALLATION_HEALTH_VALKEY_RESTARTED.cacheFix;
    } else if (restart.isKept) {
      sentence = INSTALLATION_HEALTH_VALKEY_RESTARTED.kept;
    } else if (snapshot?.isAofEnabled) {
      fix = INSTALLATION_HEALTH_VALKEY_RESTARTED.withFileFix;
    } else if (data.holds === "queues-of-its-own") {
      fix = getInstallKindWords({
        installKind: data.facts.installKind,
        both: INSTALLATION_HEALTH_VALKEY_RESTARTED.queueFix,
        byInstallKind: INSTALLATION_HEALTH_VALKEY_RESTARTED.queueFixOn,
      });
    } else {
      fix = InstallationHealthUtil.getFix(
        InstallationHealthFindingId.ValkeyRestarted,
        data.facts.installKind,
      );
    }

    return InstallationHealthUtil.finding({
      id: data.id,
      level: InstallationHealthLevel.Warn,
      title: words.title,
      words: sentence,
      fix: fix,
      values: { instance: data.instance },
      times: { restartedAt: restart.restartedAt.toISOString() },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
      guidePath: InstallationHealthUtil.getGuide(
        data.id,
        data.facts.installKind,
      ),
    });
  }

  /*
   * PostgreSQL's connections behind PgBouncer (#12913): its pools hold
   * them where large installs' sit, up to 75% of max_connections, so only
   * a share that leaves PostgreSQL no room is something to fix, and its
   * fix is the pools' (PgBouncerPools), never to turn PgBouncer on.
   */
  private static postgresConnectionsBehindPgBouncer(data: {
    connections: { inUse: number; limit: number; percent: number };
    installKind: ServerInstallKind | undefined;
  }): InstallationHealthFinding | null {
    if (data.connections.percent < POSTGRES_CONNECTIONS_FIX_PERCENT) {
      return null;
    }

    const words: { title: string; words: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.PostgresConnections
      ];

    return InstallationHealthUtil.finding({
      id: InstallationHealthFindingId.PostgresConnections,
      level: InstallationHealthLevel.Fix,
      title: words.title,
      words: words.words,
      fix: getInstallKindWords({
        installKind: data.installKind,
        both: INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX.both,
        byInstallKind:
          INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX.byInstallKind,
      }),
      values: {
        active: String(Math.floor(data.connections.inUse)),
        max: String(Math.floor(data.connections.limit)),
        percent: String(Math.round(data.connections.percent)),
      },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
    });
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

    // Of what OneUptime's role can open, not of max_connections (#12770).
    const connections: {
      inUse: number;
      limit: number;
      percent: number;
    } | null = PostgresFindingsUtil.getConnectionShare({
      inUse: usedConnections,
      usable: pg.usableConnections,
      max: pg.maxConnections,
    });

    if (connections && facts.isBehindPgBouncer) {
      // Behind PgBouncer, its pools hold the count where they are meant to (#12913).
      const behindPgBouncer: InstallationHealthFinding | null =
        InstallationHealthUtil.postgresConnectionsBehindPgBouncer({
          connections: connections,
          installKind: facts.installKind,
        });

      if (behindPgBouncer) {
        findings.push(behindPgBouncer);
      }
    } else if (connections) {
      const percent: number = connections.percent;

      if (percent >= POSTGRES_CONNECTIONS_WARN_PERCENT) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.PostgresConnections,
            level:
              percent >= POSTGRES_CONNECTIONS_FIX_PERCENT
                ? InstallationHealthLevel.Fix
                : InstallationHealthLevel.Warn,
            values: {
              active: String(Math.floor(connections.inUse)),
              max: String(Math.floor(connections.limit)),
              percent: String(Math.round(percent)),
            },
            // Where its limits, trend and setting are, on every edition (#12768).
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.capacity,
            installKind: facts.installKind,
          }),
        );
      }
    }

    // Waits that last, never OneUptime's own advisory ones (#12780).
    const lockWaits: PostgresFindingVerdict | null =
      PostgresFindingsUtil.getLockWaits(pg.lockWaits);

    if (lockWaits) {
      findings.push(
        InstallationHealthUtil.ofPostgresVerdict(
          InstallationHealthFindingId.PostgresBlockedQueries,
          lockWaits,
        ),
      );
    }

    // What holds vacuum back, and a table it has not cleaned (#12771).
    const longTransaction: PostgresFindingVerdict | null =
      PostgresFindingsUtil.getLongTransaction(pg.vacuumHolders);

    if (longTransaction) {
      findings.push(
        InstallationHealthUtil.ofPostgresVerdict(
          InstallationHealthFindingId.PostgresLongTransaction,
          longTransaction,
        ),
      );
    }

    const tableBloat: PostgresFindingVerdict | null =
      PostgresFindingsUtil.getTableBloat(pg.bloatedTable, pg.vacuumHolders);

    if (tableBloat) {
      findings.push(
        InstallationHealthUtil.ofPostgresVerdict(
          InstallationHealthFindingId.PostgresTableBloat,
          tableBloat,
        ),
      );
    }

    // The older of transaction ID and multixact ID age, named (#12770).
    const wraparound: PostgresWraparoundVerdict | null =
      PostgresFindingsUtil.getWraparound({
        transactionIdAge: pg.maxXidAge,
        multiXactIdAge: pg.maxMultiXactIdAge,
        limit: POSTGRES_XID_WRAPAROUND_LIMIT,
      });

    if (wraparound && wraparound.percent >= POSTGRES_WRAPAROUND_WARN_PERCENT) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.PostgresWraparound
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.PostgresWraparound,
          level:
            wraparound.percent >= POSTGRES_WRAPAROUND_FIX_PERCENT
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
          title: words.title,
          words: wraparound.isMultiXact
            ? INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS
            : words.words,
          fix: words.fix,
          values: { percent: String(Math.round(wraparound.percent)) },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
        }),
      );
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

  /*
   * A PostgreSQL finding PostgresFindingsUtil judged (#12780): its
   * catalogue's title, and its catalogue's words and fix where it has none
   * of its own. Its lengths of time are said as the clocks' are: whole
   * seconds under a minute, then whole minutes, hours or days.
   */
  private static ofPostgresVerdict(
    id: InstallationHealthFindingId,
    verdict: PostgresFindingVerdict,
  ): InstallationHealthFinding {
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[id];
    const plurals: Record<string, InstallationHealthPlural> = {
      ...(verdict.counts || {}),
    };

    for (const [key, seconds] of Object.entries(verdict.durations || {})) {
      const amount: ClockSkewAmount = ClockSkewUtil.getAmount(seconds * 1000);

      plurals[key] = {
        count: amount.count,
        ...(amount.unit === "second"
          ? INSTALLATION_HEALTH_SECONDS
          : INSTALLATION_HEALTH_BEHIND_BY[amount.unit]),
      };
    }

    return InstallationHealthUtil.finding({
      id: id,
      level: verdict.isFix
        ? InstallationHealthLevel.Fix
        : InstallationHealthLevel.Warn,
      title: catalogue.title,
      words: verdict.words || catalogue.words,
      fix: verdict.fix || catalogue.fix,
      values: verdict.values,
      plurals: plurals,
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
    });
  }

  /*
   * PostgreSQL's disk while it answers (#12766): how full its volume is,
   * where the install tells its size, or a write it refused for its disk;
   * and a replication slot nothing uses that keeps WAL on it, named in the
   * disk's finding when it is what to fix there, else on its own.
   */
  public static postgresDiskFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (!facts.isPostgresConnected) {
      return [];
    }

    const pg: InstallationHealthPostgresSnapshot | null | undefined =
      facts.postgresHealth;
    const findings: Array<InstallationHealthFinding> = [];
    const disk: PostgresDiskVerdict | null = PostgresDiskUtil.getDisk({
      disk: pg?.disk,
      idleSlot: pg?.idleSlot,
      diskFullWrite: facts.postgresDiskFullWrite,
      installKind: facts.installKind,
    });

    if (disk) {
      findings.push(
        InstallationHealthUtil.ofPostgresDiskVerdict(
          InstallationHealthFindingId.PostgresDisk,
          disk,
        ),
      );
    }

    const slot: PostgresDiskVerdict | null = disk?.isSlotNamed
      ? null
      : PostgresDiskUtil.getIdleSlot({
          idleSlot: pg?.idleSlot,
          disk: pg?.disk,
        });

    if (slot) {
      findings.push(
        InstallationHealthUtil.ofPostgresDiskVerdict(
          InstallationHealthFindingId.PostgresSlotRetainingWal,
          slot,
        ),
      );
    }

    return findings;
  }

  /*
   * PostgreSQL that does not answer after it refused a write of
   * OneUptime's for its full disk (#12766): its own finding says so,
   * instead of only that it does not answer. Null when none is remembered,
   * or when its ping's error says what a full disk does not explain.
   */
  private static postgresStoppedByDiskFinding(
    facts: InstallationHealthFacts,
  ): InstallationHealthFinding | null {
    const error: InstallationHealthDatastoreError | undefined = (
      facts.datastoreErrors || []
    ).find((entry: InstallationHealthDatastoreError): boolean => {
      return entry.check === InstallationHealthCheck.Postgres;
    });
    const verdict: PostgresDiskVerdict | null = PostgresDiskUtil.getStopped({
      errorKind: error ? DatastoreErrorsUtil.readKind(error.kind) : null,
      diskFullWrite: facts.postgresDiskFullWrite,
      installKind: facts.installKind,
    });

    return verdict
      ? InstallationHealthUtil.ofPostgresDiskVerdict(
          InstallationHealthFindingId.Postgres,
          verdict,
        )
      : null;
  }

  // A finding of PostgreSQL's disk (#12766), its sizes written as a disk's.
  private static ofPostgresDiskVerdict(
    id: InstallationHealthFindingId,
    verdict: PostgresDiskVerdict,
  ): InstallationHealthFinding {
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[id];
    const values: Record<string, string> = { ...verdict.values };

    for (const [key, bytes] of Object.entries(verdict.sizes)) {
      values[key] = InstallationHealthUtil.formatBytes(bytes);
    }

    return InstallationHealthUtil.finding({
      id: id,
      level: verdict.isFix
        ? InstallationHealthLevel.Fix
        : InstallationHealthLevel.Warn,
      title: catalogue.title,
      words: verdict.words || catalogue.words,
      fix: verdict.fix || catalogue.fix,
      values: values,
      times: verdict.times,
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
    });
  }

  /*
   * The datastores' versions against those OneUptime runs on (#12893,
   * DatastoreVersionHealth), one finding a datastore: older than the
   * oldest is something to fix; at its end of life, or within
   * END_OF_LIFE_WARNING_MONTHS of it, worth a look; newer than the newest
   * tested, worth knowing.
   */
  public static datastoreVersionFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    return DatastoreVersionHealthUtil.getReadings(facts.datastoreVersions).map(
      (reading: DatastoreVersionReading): InstallationHealthFinding => {
        let id: InstallationHealthFindingId =
          InstallationHealthFindingId.DatastoreVersionUntested;
        let level: InstallationHealthLevel = InstallationHealthLevel.Info;

        if (reading.verdict === DatastoreVersionVerdict.Unsupported) {
          id = InstallationHealthFindingId.DatastoreVersionUnsupported;
          level = InstallationHealthLevel.Fix;
        } else if (reading.verdict === DatastoreVersionVerdict.EndOfLife) {
          id = InstallationHealthFindingId.DatastoreVersionEndOfLife;
          level = InstallationHealthLevel.Warn;
        }

        const catalogue: { title: string; words: string } =
          INSTALLATION_HEALTH_WORDS[id];

        /*
         * The end of life's own fix names PostgreSQL's ways to move; another
         * datastore's is moved as the upgrade guide says.
         */
        const fix: string =
          id === InstallationHealthFindingId.DatastoreVersionEndOfLife &&
          reading.name !== Datastore.PostgreSQL
            ? DATASTORE_VERSION_WORDS.unsupported.fix
            : InstallationHealthUtil.getFix(id, facts.installKind);

        return InstallationHealthUtil.finding({
          id: `${id}-${reading.name.toLowerCase()}`,
          level: level,
          title: catalogue.title,
          words: reading.isPastEndOfLife
            ? DATASTORE_VERSION_WORDS.endOfLife.wordsAfter
            : catalogue.words,
          fix: fix,
          values: DatastoreVersionHealthUtil.getValues(reading),
          guidePath: DATASTORE_VERSIONS_GUIDE,
        });
      },
    );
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

    // Read-only tables, Keeper and the distributed insert queue (#12765).
    const replicas: ClickhouseReplicasState | null | undefined = ch.replicas;

    if (replicas && replicas.readOnlyTables > 0) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseReplicasReadOnly
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.ClickhouseReplicasReadOnly,
          level: InstallationHealthLevel.Fix,
          title: words.title,
          words:
            replicas.sessionExpiredTables > 0
              ? INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_SESSION_EXPIRED_WORDS
              : words.words,
          fix: words.fix,
          values: {
            tables: formatClickhouseTableList({
              names: replicas.readOnlyTableNames,
              count: replicas.readOnlyTables,
            }),
          },
          plurals: {
            readOnly: {
              ...INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_TABLES,
              count: replicas.readOnlyTables,
            },
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
        }),
      );
    }

    if (
      isClickhouseKeeperUnreachable({ keeper: ch.keeper, replicas: replicas })
    ) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ClickhouseKeeperUnreachable,
          level: InstallationHealthLevel.Fix,
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
        }),
      );
    }

    const queue: ClickhouseDistributionQueueState | null | undefined =
      ch.distributionQueue;

    if (queue && queue.failingFiles > 0) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ClickhouseDistributionQueue,
          level: InstallationHealthLevel.Warn,
          values: {
            table: queue.failingTable || "unknown",
            errors: String(queue.maxErrorCount),
          },
          plurals: {
            files: {
              ...INSTALLATION_HEALTH_CLICKHOUSE_QUEUED_FILES,
              count: queue.failingFiles,
            },
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
        }),
      );
    }

    // The inserts ClickHouse refused of late, a finding a reason.
    for (const group of groupClickhouseInsertRefusals(
      ch.insertRefusals || [],
    )) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseInsertsRefused
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.ClickhouseInsertsRefused}-${group.code}`,
          level: InstallationHealthLevel.Fix,
          title: words.title,
          words: words.words,
          fix: InstallationHealthUtil.clickhouseInsertRefusalFix(facts, group),
          values: { tables: group.tables.join(", "), error: group.name },
          times: { time: group.lastAt },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
        }),
      );
    }

    // Telemetry kept past its retention: what retention should have freed (#12779).
    const retention: ClickhouseRetentionBacklog | null | undefined =
      ch.retention;
    const retentionCommands: { drop: string; materialize: string } | null =
      retention && retention.bytes > 0
        ? getClickhouseRetentionCommands(retention)
        : null;

    if (retention && retentionCommands) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.RetentionNotApplied,
          level: InstallationHealthLevel.Warn,
          values: {
            bytes: InstallationHealthUtil.formatBytes(retention.bytes),
            tables: formatClickhouseRetentionTables({
              backlog: retention,
              formatBytes: InstallationHealthUtil.formatBytes,
            }),
            drop: retentionCommands.drop,
            materialize: retentionCommands.materialize,
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
          guidePath: INSTALLATION_HEALTH_GUIDES.clickhouseRetention,
        }),
      );
    }

    return findings;
  }

  /*
   * A refused insert's fix (#12765): the fix of what causes it - a full
   * disk's, by how the server was installed; a read-only table's; Keeper's
   * - or, for a password ClickHouse no longer takes, what to set.
   */
  private static clickhouseInsertRefusalFix(
    facts: InstallationHealthFacts,
    group: ClickhouseInsertRefusalGroup,
  ): string {
    switch (group.code) {
      case ClickhouseInsertRefusalCode.NotEnoughSpace:
        return InstallationHealthUtil.clickhouseDiskFix(facts);
      case ClickhouseInsertRefusalCode.TableIsReadOnly:
        return INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseReplicasReadOnly
        ].fix;
      case ClickhouseInsertRefusalCode.KeeperException:
      case ClickhouseInsertRefusalCode.NoZookeeper:
        return INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseKeeperUnreachable
        ].fix;
      case ClickhouseInsertRefusalCode.AuthenticationFailed:
        return getInstallKindWords({
          installKind: facts.installKind,
          both: INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
          byInstallKind: INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX_ON,
        });
      default:
        return INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseInsertsRefused
        ].fix;
    }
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
        // The settings the replica that raised it is set by (#12962), on this install (#13059).
        const ownFix: ProbeFixWords | null = getInvertedBatchingFixOnDeployment(
          worst,
          facts.installKind,
        );

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbeInvertedBatching}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: ownFix?.fix || words.fix,
            values: {
              probe: probeName,
              workers: String(worst?.monitoringWorkers ?? 0),
              fetchLimit: String(worst?.monitorFetchLimit ?? 0),
              ...ownFix?.values,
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
        const words: { title: string; words: string } =
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.ProbePlaywrightUnavailable
          ];

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbePlaywrightUnavailable}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: InstallationHealthUtil.getFix(
              InstallationHealthFindingId.ProbePlaywrightUnavailable,
              facts.installKind,
            ),
            values: {
              probe: probeName,
              reason: reason,
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          }),
        );
      }

      /*
       * One finding for each kind of trouble its copies have, naming them,
       * with the one setting for that kind (#12791, ProbeReplicaDegraded).
       */
      for (const degraded of getProbeReplicaDegradedFindings({
        probe: probeEntry,
        secondsWords: INSTALLATION_HEALTH_SECONDS,
        installKind: facts.installKind,
      })) {
        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbeReplicaDegraded}-${degraded.idPart}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Warn,
            title:
              INSTALLATION_HEALTH_WORDS[
                InstallationHealthFindingId.ProbeReplicaDegraded
              ].title,
            words: degraded.words,
            fix: degraded.fix,
            values: { probe: probeName, ...degraded.values },
            plurals: degraded.plurals,
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          }),
        );
      }

      /*
       * Its clock against OneUptime's (#12967): the replica furthest off,
       * worth a look past 30 seconds, something to fix past five minutes.
       */
      const clock: ProbeClockSkewVerdict | null = ProbeClockSkewUtil.getVerdict(
        replicas.map(
          (replica: ProbeReplicaDiagnostics): number | null | undefined => {
            return replica.clockSkewMs;
          },
        ),
      );

      if (clock) {
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ProbeClockSkew];
        const amount: ClockSkewAmount = ProbeClockSkewUtil.getAmount(
          clock.skewMs,
        );

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbeClockSkew}-${probeEntry.probeId}`,
            level: clock.isFix
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
            title: words.title,
            words: clock.isProbeAhead
              ? PROBE_CLOCK_SKEW_AHEAD_WORDS
              : words.words,
            fix: words.fix,
            values: { probe: probeName },
            plurals: {
              amount: {
                count: amount.count,
                ...(amount.unit === "second"
                  ? CLOCK_SKEW_SECONDS
                  : INSTALLATION_HEALTH_BEHIND_BY[amount.unit]),
              },
            },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          }),
        );
      }

      /*
       * The internet access it had and lost (#12957, ProbeEgress): when,
       * why, and the monitors of public addresses it holds meanwhile. Never
       * a probe that did not reach the internet since it started.
       */
      const egressLoss: ProbeEgressLoss | null = ProbeEgressUtil.getLoss(
        replicas.map(
          (replica: ProbeReplicaDiagnostics): ProbeEgress | undefined => {
            return replica.egress;
          },
        ),
      );

      if (egressLoss) {
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.ProbeEgressLost
          ];

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbeEgressLost}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Fix,
            title: words.title,
            words: egressLoss.holdsResults
              ? words.words
              : PROBE_EGRESS_LOST_NOT_HOLDING_WORDS,
            fix: words.fix,
            values: {
              probe: probeName,
              error: egressLoss.error || PROBE_EGRESS_UNKNOWN_ERROR,
            },
            ...(egressLoss.holdsResults
              ? {
                  plurals: {
                    monitors: {
                      count: egressLoss.heldMonitorCount,
                      ...INSTALLATION_HEALTH_MONITORS,
                    },
                  },
                }
              : {}),
            times: { time: egressLoss.lostAt },
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.probes,
          }),
        );
      }

      // Most of its checks failed while other probes saw them up (#12957).
      const disagreement: ProbeDisagreement | undefined =
        probeEntry.disagreement;

      if (disagreement) {
        const words: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.ProbeDisagreement
          ];

        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.ProbeDisagreement}-${probeEntry.probeId}`,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: words.fix,
            values: {
              probe: probeName,
              percent: String(disagreement.failedPercent),
            },
            plurals: {
              monitors: {
                count: disagreement.monitorCount,
                ...INSTALLATION_HEALTH_MONITORS,
              },
            },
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
          installKind: facts.installKind,
        }),
      );
    }

    const config: InstallationHealthRuntimeConfig | null | undefined =
      facts.runtimeConfig;

    /*
     * TLS verification turned off, and a shipped ENCRYPTION_SECRET, in any
     * server process that says its settings (#12772): a worker's shows
     * whichever process answers, naming the processes when it is not all
     * of them. Without them - Valkey away, processes from before - the
     * answering process's own, as before.
     */
    findings.push(
      ...InstallationHealthUtil.processConfigFindings({
        facts: facts,
        id: InstallationHealthFindingId.InsecureTlsBypass,
        words: INSTALLATION_HEALTH_PROCESS_CONFIG_WORDS.tlsBypass,
        // No page is about it: its guide says how (#12791).
        adminPath: null,
        isSo: (processConfig: ProcessConfig): boolean => {
          return processConfig.isTlsVerifyDisabled;
        },
        isAnsweringSo: config?.isTlsVerifyDisabled === true,
      }),
      ...InstallationHealthUtil.processConfigFindings({
        facts: facts,
        id: InstallationHealthFindingId.ShippedEncryptionSecret,
        words: INSTALLATION_HEALTH_PROCESS_CONFIG_WORDS.shippedEncryptionSecret,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.setup,
        isSo: (processConfig: ProcessConfig): boolean => {
          return (
            processConfig.isEncryptionSecretShipped &&
            !processConfig.isDevelopment
          );
        },
        isAnsweringSo:
          config?.isEncryptionSecretShipped === true &&
          config.isDevelopment !== true,
      }),
    );

    // An invalid setting in any process, with the roles that found it (#12772).
    const invalidEnvVars: Array<string> =
      InstallationHealthUtil.getInvalidEnvVars(facts);

    if (config) {
      /*
       * The certificate authorities of your own OneUptime trusts: a file it
       * cannot read, or one of them that expires soon or has (#12974).
       */
      findings.push(
        ...InstallationHealthUtil.trustedCaCertificateFindings(
          config.trustedCaCertificates,
          facts.installKind,
        ),
      );

      findings.push(
        ...InstallationHealthUtil.bootWarningFindings(config, facts),
      );

      /*
       * A warning, not a fix: until the next major version, a CA given
       * without verification on is not checked by default (#12856).
       */
      if (config.isDatabaseTlsUnverified === true) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.DatabaseTlsUnverified,
            level: InstallationHealthLevel.Warn,
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
            installKind: facts.installKind,
          }),
        );
      }

      if (config.isTelemetryFireAndForget === true) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.TelemetryFireAndForget,
            level: InstallationHealthLevel.Warn,
            guidePath: INSTALLATION_HEALTH_GUIDES.changedDefaults,
            installKind: facts.installKind,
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
            // The quickstart's own fix: its key is in a volume (#13059).
            installKind: facts.installKind,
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
    }

    if (invalidEnvVars.length > 0) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.InvalidEnvironmentConfig,
          level: InstallationHealthLevel.Warn,
          values: { vars: invalidEnvVars.join(", ") },
          installKind: facts.installKind,
          // Each setting's row in Settings > Configuration (#12880).
          links: InstallationHealthUtil.settingLinksOf(invalidEnvVars),
        }),
      );
    }

    // What the Helm chart found wrong with its values as it rendered (#12860).
    if (config) {
      InstallationHealthUtil.addChartConfigurationFindings(config, findings);
    }

    return findings;
  }

  /*
   * A runtime check's finding: in the server processes that say their
   * settings, naming them when the check applies to some and not all; in
   * the answering process alone when none says so. Either way its fix is
   * this install's (getFix, #12793).
   */
  public static processConfigFindings(data: {
    facts: InstallationHealthFacts;
    id:
      | InstallationHealthFindingId.InsecureTlsBypass
      | InstallationHealthFindingId.ShippedEncryptionSecret;
    words: string;
    // Null for a finding no page is about, whose guide says how (#12791).
    adminPath: string | null;
    isSo: (config: ProcessConfig) => boolean;
    isAnsweringSo: boolean;
  }): Array<InstallationHealthFinding> {
    const saying: Array<ProcessRunning> = ProcessHealthUtil.getProcessesWhere(
      data.facts.processes,
      (): boolean => {
        return true;
      },
    );
    const so: Array<ProcessRunning> = ProcessHealthUtil.getProcessesWhere(
      data.facts.processes,
      data.isSo,
    );

    if (so.length > 0 && so.length < saying.length) {
      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[data.id];

      return [
        InstallationHealthUtil.finding({
          id: data.id,
          level: InstallationHealthLevel.Fix,
          title: catalogue.title,
          words: data.words,
          fix: InstallationHealthUtil.getFix(data.id, data.facts.installKind),
          values: { processes: ProcessHealthUtil.describeProcesses(so) },
          adminPath: data.adminPath,
        }),
      ];
    }

    if (so.length > 0 || data.isAnsweringSo) {
      return [
        InstallationHealthUtil.ofCatalogue({
          id: data.id,
          level: InstallationHealthLevel.Fix,
          adminPath: data.adminPath,
          installKind: data.facts.installKind,
        }),
      ];
    }

    return [];
  }

  /*
   * A link to each setting's row in Settings > Configuration, which says
   * the value it runs with and the line that changes it (#12880). An entry
   * starts with a setting's name: the name alone, the name and the roles
   * that found it (getInvalidEnvVars), or the name and what each process
   * runs with (getSettingsDifferSpecs).
   */
  public static settingLinksOf(
    entries: Array<string>,
  ): Array<InstallationHealthLink> {
    const links: Array<InstallationHealthLink> = [];
    // The setting's name an entry opens with ("NAME (role)", "NAME=value").
    const settingName: RegExp = /^[A-Za-z_][A-Za-z0-9_]*/;

    for (const entry of entries) {
      const name: string = (settingName.exec(entry.trim()) || [""])[0];

      if (
        name &&
        !links.some((link: InstallationHealthLink): boolean => {
          return link.text === name;
        })
      ) {
        links.push({
          text: name,
          adminPath: `${INSTALLATION_HEALTH_ADMIN_PATHS.configuration}#${name}`,
        });
      }
    }

    return links;
  }

  /*
   * The settings found invalid, each once: in a server process that says
   * its settings, with the roles that found it ("DATABASE_MAX_OPEN_CONNECTIONS
   * (worker)"), then in the answering process, as before (#12772).
   */
  public static getInvalidEnvVars(
    facts: InstallationHealthFacts,
  ): Array<string> {
    const named: Map<string, string> = new Map<string, string>();

    for (const entry of ProcessHealthUtil.getInvalidEnvVars(facts.processes)) {
      named.set(entry.name, `${entry.name} (${entry.roles.join(", ")})`);
    }

    const answering: unknown = facts.runtimeConfig?.invalidEnvVars;

    for (const name of Array.isArray(answering) ? answering : []) {
      const trimmed: string = typeof name === "string" ? name.trim() : "";

      if (trimmed && !named.has(trimmed)) {
        named.set(trimmed, trimmed);
      }
    }

    return Array.from(named.values());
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
   * is. Email that is refused is refused there too. Each fix is the one
   * for both installs, except on the standalone quickstart, which has its
   * own (#13059).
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
          installKind: facts.installKind,
        }),
      );
    }

    if (config.isClusterKeyShipped === true && !isDevelopment) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.ShippedClusterKey,
          level: InstallationHealthLevel.Warn,
          guidePath: INSTALLATION_HEALTH_GUIDES.oneuptimeSecret,
          installKind: facts.installKind,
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
          installKind: facts.installKind,
        }),
      );
    }

    if (config.isInboundEmailSecretMissing === true) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.InboundEmailSecretMissing,
          level: InstallationHealthLevel.Fix,
          guidePath: INSTALLATION_HEALTH_GUIDES.inboundEmailSecret,
          installKind: facts.installKind,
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

  // The Admin Dashboard opened at another address than its links (#12777).
  public static addressFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    return facts.addressMismatch
      ? [InstallationHealthUtil.addressMismatchFinding(facts.addressMismatch)]
      : [];
  }

  /*
   * An address mismatch's finding: the server's, with the fix for how it was
   * installed, and the Admin Dashboard's own, made in the browser, with both.
   */
  public static addressMismatchFinding(
    mismatch: InstallationHealthAddressMismatch,
  ): InstallationHealthFinding {
    const words: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.AddressMismatch];

    let fix: string = words.fix;

    if (mismatch.installKind === ServerInstallKind.DockerCompose) {
      fix = INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerCompose;
    } else if (mismatch.installKind === ServerInstallKind.Kubernetes) {
      fix = INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.kubernetes;
    } else if (
      mismatch.installKind === ServerInstallKind.DockerComposeQuickstart
    ) {
      fix = INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerComposeQuickstart;
    }

    return InstallationHealthUtil.finding({
      id: InstallationHealthFindingId.AddressMismatch,
      level: InstallationHealthLevel.Warn,
      title: words.title,
      words: words.words,
      fix: fix,
      values: {
        openedAt: mismatch.openedAt,
        host: mismatch.host,
        httpProtocol: mismatch.httpProtocol,
        linksAt: mismatch.linksAt,
        openedHost: mismatch.openedHost,
        openedProtocol: mismatch.openedProtocol,
      },
      guidePath: INSTALLATION_HEALTH_GUIDES.address,
    });
  }

  /*
   * An answer with the address mismatch of the Admin Dashboard that asks,
   * as evaluate() would have found it, or the answer as it is when there is
   * none. The answer the Workers kept (#12786) was checked for no one
   * browser, so the GET adds the asker's own here.
   */
  public static withAddressMismatch(data: {
    answer: InstallationHealthAnswer;
    mismatch: InstallationHealthAddressMismatch | null;
  }): InstallationHealthAnswer {
    if (!data.mismatch) {
      return data.answer;
    }

    return {
      ...data.answer,
      findings: InstallationHealthUtil.worstFirst([
        ...data.answer.findings.filter(
          (finding: InstallationHealthFinding): boolean => {
            return finding.id !== InstallationHealthFindingId.AddressMismatch;
          },
        ),
        InstallationHealthUtil.addressMismatchFinding(data.mismatch),
      ]),
    };
  }

  /*
   * Live updates connections the App servers refused, past
   * REALTIME_CONNECTION_ERRORS_WARN_COUNT in the last hour (#12776): with
   * the reason behind most of them, when one is.
   */
  public static realtimeConnectionFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const counts: RealtimeConnectionErrorCounts | null | undefined =
      facts.realtimeConnectionErrors;

    if (!counts || !RealtimeConnectionErrorsUtil.isTooMany(counts)) {
      return [];
    }

    const kind: RealtimeConnectionErrorKind | null =
      RealtimeConnectionErrorsUtil.getMostCommonKind(counts);
    const isMost: boolean =
      kind !== null && (counts.byKind[kind] || 0) * 2 > counts.total;
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.RealtimeConnectionErrors
      ];

    let words: { words: string; fix: string } = catalogue;

    if (isMost && kind === RealtimeConnectionErrorKind.UpgradeNotForwarded) {
      words =
        INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS.upgradeNotForwarded;
    } else if (isMost && kind === RealtimeConnectionErrorKind.UnknownSession) {
      words =
        INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS.unknownSession;
    }

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.RealtimeConnectionErrors,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: words.words,
        fix: words.fix,
        values: { path: REALTIME_PATH },
        plurals: {
          connections: {
            count: counts.total,
            ...INSTALLATION_HEALTH_LIVE_UPDATES_CONNECTIONS,
          },
        },
        // The proxy of this install: Docker Compose's, or the ingress controller's (#12794).
        guidePath: InstallationHealthUtil.getGuide(
          InstallationHealthFindingId.RealtimeConnectionErrors,
          facts.installKind,
        ),
      }),
    ];
  }

  /*
   * A day of live updates connections, none of which had a WebSocket
   * (#12976), with the fix of the proxy the last address check named, when
   * it named one.
   */
  public static liveUpdatesLongPollingFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const counts: RealtimeTransportCounts | null | undefined =
      facts.realtimeTransports;

    if (!counts || !RealtimeTransportsUtil.isLongPollingOnly(counts)) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.LiveUpdatesLongPollingOnly
      ];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.LiveUpdatesLongPollingOnly,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: catalogue.words,
        fix: getProxyFix(ProxyFixKind.WebSocket, facts.addressCheck?.proxy),
        values: { path: REALTIME_PATH },
        plurals: {
          connections: {
            count: counts.polling,
            ...INSTALLATION_HEALTH_LIVE_UPDATES_CONNECTIONS,
          },
        },
        guidePath: InstallationHealthUtil.getGuide(
          InstallationHealthFindingId.LiveUpdatesLongPollingOnly,
          facts.installKind,
        ),
      }),
    ];
  }

  /*
   * What the last Network check found (#12778): the names that do not
   * resolve, in one finding with the resolvers asked, then each host that
   * could not be connected to, whose certificate is not trusted, or that
   * the proxy did not open the way to - titled by the feature it is for.
   * The check asks only about features that are set up (NetworkCheckTargets).
   */
  public static networkFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const result: NetworkCheckResult | null | undefined = facts.networkCheck;

    if (!result) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];
    const unresolved: Array<string> = Array.from(
      new Set(
        result.hosts
          .filter((host: NetworkCheckHostResult): boolean => {
            return host.outcome === NetworkCheckOutcome.DnsFailed;
          })
          .map((host: NetworkCheckHostResult): string => {
            return host.host;
          }),
      ),
    );

    if (unresolved.length > 0) {
      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.NetworkDnsFailed];
      const words: { words: string; fix: string } =
        result.resolvers.length > 0
          ? catalogue
          : INSTALLATION_HEALTH_NETWORK_WORDS.dnsWithoutResolvers;

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.NetworkDnsFailed,
          level: InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: words.words,
          fix: words.fix,
          values: {
            hosts: unresolved.join(", "),
            resolvers: result.resolvers.join(", "),
          },
          guidePath: INSTALLATION_HEALTH_GUIDES.network,
        }),
      );
    }

    for (const host of result.hosts) {
      const id: InstallationHealthFindingId | null =
        NetworkCheckUtil.isFailure(host.outcome) &&
        host.outcome !== NetworkCheckOutcome.DnsFailed
          ? host.outcome === NetworkCheckOutcome.TlsFailed
            ? InstallationHealthFindingId.NetworkTlsFailed
            : host.outcome === NetworkCheckOutcome.ProxyFailed
              ? InstallationHealthFindingId.NetworkProxyFailed
              : InstallationHealthFindingId.NetworkUnreachable
          : null;

      if (!id) {
        continue;
      }

      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[id];
      let words: string = catalogue.words;
      // In the words of this install where it has its own (#12974).
      let fix: string = InstallationHealthUtil.getFix(id, facts.installKind);

      if (id === InstallationHealthFindingId.NetworkUnreachable) {
        words =
          host.outcome === NetworkCheckOutcome.Refused
            ? INSTALLATION_HEALTH_NETWORK_WORDS.refused
            : host.outcome === NetworkCheckOutcome.TimedOut
              ? INSTALLATION_HEALTH_NETWORK_WORDS.timedOut
              : host.outcome === NetworkCheckOutcome.NoRoute
                ? INSTALLATION_HEALTH_NETWORK_WORDS.noRoute
                : catalogue.words;
        fix = host.usesProxy
          ? catalogue.fix
          : INSTALLATION_HEALTH_NETWORK_WORDS.directFix;
      } else if (
        id === InstallationHealthFindingId.NetworkTlsFailed &&
        !host.issuer
      ) {
        words = INSTALLATION_HEALTH_NETWORK_WORDS.tlsHandshake.words;
        fix = INSTALLATION_HEALTH_NETWORK_WORDS.tlsHandshake.fix;
      }

      const values: Record<string, string> = {
        host: host.host,
        port: String(host.port),
      };

      if (words.includes("{{error}}")) {
        values["error"] = host.error || "-";
      }

      if (words.includes("{{issuer}}")) {
        values["issuer"] = host.issuer || "-";
      }

      findings.push(
        InstallationHealthUtil.finding({
          id: `${id}-${host.service}-${host.host}-${host.port}`,
          level: InstallationHealthLevel.Warn,
          title: INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES[host.service],
          words: words,
          fix: fix,
          values: values,
          guidePath: INSTALLATION_HEALTH_GUIDES.network,
        }),
      );
    }

    return findings;
  }

  /*
   * The certificate authorities of your own OneUptime trusts (#12974): the
   * file that cannot be read or holds none is to fix; each certificate that
   * expires within TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS is worth a look,
   * one that has expired is to fix (TrustedCaCertificatesHealth).
   */
  public static trustedCaCertificateFindings(
    trusted: InstallationHealthTrustedCaCertificates | null | undefined,
    installKind: ServerInstallKind | null | undefined,
  ): Array<InstallationHealthFinding> {
    return TrustedCaCertificatesHealthUtil.getNotices(trusted).map(
      (notice: TrustedCaCertificateNotice): InstallationHealthFinding => {
        const id: InstallationHealthFindingId = notice.certificate
          ? InstallationHealthFindingId.TrustedCaCertificateExpiry
          : InstallationHealthFindingId.TrustedCaCertificatesUnreadable;
        const catalogue: { title: string; words: string; fix: string } =
          INSTALLATION_HEALTH_WORDS[id];

        if (!notice.certificate) {
          return InstallationHealthUtil.finding({
            id: id,
            level: InstallationHealthLevel.Fix,
            title: catalogue.title,
            words:
              notice.kind === TrustedCaCertificateNoticeKind.NoCertificates
                ? INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS
                : catalogue.words,
            fix: InstallationHealthUtil.getFix(id, installKind),
            values: { reason: (trusted && trusted.reason) || "-" },
            // No page sets it: its guide says how (#12791).
            adminPath: null,
          });
        }

        const isExpired: boolean =
          notice.kind === TrustedCaCertificateNoticeKind.Expired;

        return InstallationHealthUtil.finding({
          id: `${id}-${TrustedCaCertificatesHealthUtil.getIdSuffix(notice.certificate)}`,
          level: isExpired
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: isExpired
            ? catalogue.words
            : INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS,
          fix: InstallationHealthUtil.getFix(id, installKind),
          values: { subject: notice.certificate.subject },
          plurals: isExpired
            ? undefined
            : {
                expiresIn: {
                  count: Math.max(
                    1,
                    Math.floor(notice.certificate.daysUntilExpiry),
                  ),
                  ...INSTALLATION_HEALTH_BEHIND_BY.day,
                },
              },
          times: { expiresAt: notice.certificate.expiresAt },
          // No page sets it: its guide says how (#12791).
          adminPath: null,
        });
      },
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
      /*
       * Tenant custom domains (status pages, public dashboards, forms) belong
       * to their projects and resources, whose Setup health says what is
       * wrong with them, never to the server's master admin health
       * dashboard (#13012).
       */
      if (cert.isPrimaryHost === false) {
        continue;
      }

      const domain: string = (cert.domain || "").trim();

      if (!domain) {
        continue;
      }

      // Let's Encrypt's reason, and HOST's fix by it (#12969).
      const reason: string | null = InstallationHealthUtil.tlsReasonOf(cert);
      const fix: string =
        (cert.isPrimaryHost === true &&
          INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE[
            cert.lastOrderCause as CertificateOrderFailureCause
          ]) ||
        catalogue.fix;
      const values: Record<string, string> = reason
        ? { domain, reason }
        : { domain };

      // HOST's first certificate, never issued (#12970).
      if (cert.status === "not_issued") {
        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.TlsCertificateExpiry}-${domain}`,
            level: InstallationHealthLevel.Fix,
            title: catalogue.title,
            words: reason
              ? INSTALLATION_HEALTH_TLS_NOT_ISSUED_REASON_WORDS
              : INSTALLATION_HEALTH_TLS_NOT_ISSUED_WORDS,
            fix: fix,
            values: values,
          }),
        );
        continue;
      }

      if (cert.status === "expired") {
        findings.push(
          InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.TlsCertificateExpiry}-${domain}`,
            level: InstallationHealthLevel.Fix,
            title: catalogue.title,
            words: reason
              ? INSTALLATION_HEALTH_TLS_EXPIRED_REASON_WORDS
              : catalogue.words,
            fix: fix,
            values: values,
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
            words: reason
              ? INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS
              : INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
            fix: fix,
            values: values,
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
            words: reason
              ? INSTALLATION_HEALTH_TLS_EXPIRING_REASON_WORDS
              : INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
            fix: fix,
            values: values,
            plurals: {
              expiresIn: {
                count: days,
                ...INSTALLATION_HEALTH_BEHIND_BY.day,
              },
            },
          }),
        );
      }
    }

    return findings;
  }

  /*
   * The certificate people get at HOST, read from the server itself
   * (#12970), when browsers refuse it, it expires within two weeks, or it
   * could not be read from here - never to fix then. One HOST's own
   * certificate already speaks for (a TLS finding for HOST, with Let's
   * Encrypt's reason) is not said twice: the ingress's temporary one, or
   * the same certificate expiring.
   */
  public static servedCertificateFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const served: ServedCertificateFact | null | undefined =
      facts.servedCertificate;

    if (!served) {
      return [];
    }

    const variant: {
      level: InstallationHealthLevel;
      words: string;
      fix: string;
    } | null = INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS[served.state];

    if (!variant) {
      return [];
    }

    // Your own certificate for HOST (#12971): where its fix is.
    const own:
      | {
          words?: string | undefined;
          fix: string;
          fixOn?: InstallKindWords | undefined;
        }
      | undefined = served.isOwnCertificate
      ? INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS[served.state]
      : undefined;

    const hasHostFinding: boolean = (facts.tlsCertificateIssues || []).some(
      (cert: InstallationHealthTlsCertificateIssue): boolean => {
        return cert.isPrimaryHost === true;
      },
    );

    if (
      hasHostFinding &&
      (served.state === ServedCertificateState.Placeholder ||
        served.state === ServedCertificateState.Expired ||
        served.state === ServedCertificateState.ExpiringSoon)
    ) {
      return [];
    }

    const values: Record<string, string> = {
      address: served.address,
      issuer: served.issuer || SERVED_CERTIFICATE_UNNAMED_ISSUER,
      reason: served.reason || "",
    };
    const times: Record<string, string> = served.expiresAt
      ? { expiresAt: served.expiresAt }
      : {};

    if (!served.expiresAt) {
      values["expiresAt"] = "";
    }

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.TlsServedCertificate,
        level: variant.level,
        title:
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.TlsServedCertificate
          ].title,
        words: own?.words || variant.words,
        // In the standalone quickstart's own words there (#13059).
        fix: own
          ? getInstallKindWords({
              installKind: facts.installKind,
              both: own.fix,
              byInstallKind: own.fixOn,
            })
          : variant.fix,
        values: values,
        plurals:
          served.state === ServedCertificateState.ExpiringSoon
            ? {
                expiresIn: {
                  count: Math.max(1, Math.floor(served.daysUntilExpiry || 0)),
                  ...INSTALLATION_HEALTH_BEHIND_BY.day,
                },
              }
            : undefined,
        times: times,
        guidePath: INSTALLATION_HEALTH_GUIDES.tlsCertificates,
      }),
    ];
  }

  // An order's reason, as a TLS finding shows it: cut, and never empty.
  private static tlsReasonOf(
    cert: InstallationHealthTlsCertificateIssue,
  ): string | null {
    const reason: string = (cert.lastOrderError || "").trim();

    if (!reason) {
      return null;
    }

    return reason.length > TLS_REASON_LENGTH
      ? `${reason.slice(0, TLS_REASON_LENGTH - 3).trimEnd()}...`
      : reason;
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

      // Since when, in the reader's zone, when the server says (#12951).
      const since: string | null =
        entry.failingSince &&
        !Number.isNaN(new Date(entry.failingSince).getTime())
          ? entry.failingSince
          : null;

      /*
       * The credentials refused when they were last checked (#12949): when
       * that was, in the reader's zone, rather than since when.
       */
      const checkedAt: string | null =
        entry.isCredentialsRefused &&
        entry.credentialsCheckedAt &&
        !Number.isNaN(new Date(entry.credentialsCheckedAt).getTime())
          ? entry.credentialsCheckedAt
          : null;

      findings.push(
        InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.ExtendedSendingChannelFailing}-${key}`,
          level: InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: checkedAt
            ? INSTALLATION_HEALTH_MESSAGING_CHANNEL_CREDENTIALS_REFUSED_WORDS
            : since
              ? INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS
              : catalogue.words,
          fix: catalogue.fix,
          values: {
            channel: displayChannel,
            error: entry.lastFailure?.trim() || "Unknown error.",
          },
          ...(checkedAt
            ? { times: { checkedAt: checkedAt } }
            : since
              ? { times: { since: since } }
              : {}),
          adminPath: adminPath,
        }),
      );
    }

    return findings;
  }

  /*
   * Twilio's callbacks (#12940, TwilioCallbacks): each kind refused in the
   * last day, keypad presses first, with how many, when the last was and
   * why; and, when none arrive at all, the SMS and calls left waiting for
   * theirs. Worth a look, and something to fix while on-call calls go out
   * through Twilio - pressing 1 then does not work. A keypad press refused
   * always is: it was a responder's acknowledgement.
   */
  public static twilioCallbackFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const callbacks: InstallationHealthTwilioCallbacks | null | undefined =
      facts.twilioCallbacks;

    if (!callbacks) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];
    const refused: { title: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.TwilioCallbacksRefused
      ];

    for (const kind of TwilioCallbacksUtil.getRefusedKinds(callbacks)) {
      const words: { words: string; one: string; other: string } =
        TWILIO_CALLBACKS_REFUSED_WORDS[kind.kind];

      findings.push(
        InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.TwilioCallbacksRefused}-${kind.kind}`,
          level: TwilioCallbacksUtil.isRefusalToFix(
            kind.kind,
            callbacks.isOnCallCallsInUse,
          )
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title: refused.title,
          words: words.words,
          fix: InstallationHealthUtil.getFix(
            InstallationHealthFindingId.TwilioCallbacksRefused,
            facts.installKind,
          ),
          values: {
            reason: kind.lastRefusalReason || "Unknown reason.",
          },
          plurals: {
            refused: {
              count: kind.refused,
              one: words.one,
              other: words.other,
            },
          },
          times: { time: kind.lastRefusedAt || "" },
          guidePath: INSTALLATION_HEALTH_GUIDES.twilioCallbacksRefused,
        }),
      );
    }

    const unanswered: TwilioCallbacksUnanswered | null = callbacks.unanswered;

    if (unanswered && TwilioCallbacksUtil.isNotReaching(callbacks)) {
      const words: string =
        unanswered.sms > 0 && unanswered.calls > 0
          ? TWILIO_CALLBACKS_NOT_REACHING_WORDS.both
          : unanswered.sms > 0
            ? TWILIO_CALLBACKS_NOT_REACHING_WORDS.sms
            : TWILIO_CALLBACKS_NOT_REACHING_WORDS.calls;

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.TwilioCallbacksNotReaching,
          level: callbacks.isOnCallCallsInUse
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title:
            INSTALLATION_HEALTH_WORDS[
              InstallationHealthFindingId.TwilioCallbacksNotReaching
            ].title,
          words: words,
          fix: InstallationHealthUtil.getFix(
            InstallationHealthFindingId.TwilioCallbacksNotReaching,
            facts.installKind,
          ),
          plurals: {
            sms: {
              count: unanswered.sms,
              ...TWILIO_CALLBACKS_NOT_REACHING_WORDS.smsCount,
            },
            calls: {
              count: unanswered.calls,
              ...TWILIO_CALLBACKS_NOT_REACHING_WORDS.callsCount,
            },
          },
          times: { time: unanswered.newestUnansweredAt || "" },
          guidePath: INSTALLATION_HEALTH_GUIDES.twilioCallbacksNotReaching,
        }),
      );
    }

    return findings;
  }

  /*
   * A custom notification channel whose pages fail (#12943), since when
   * and why: something to fix when it pages everyone - everybody's rules
   * page through it, and it is the fallback - and worth a look when people
   * add it themselves. Fixed on the Custom Channels page.
   */
  public static customChannelFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.CustomChannelFailing
      ];

    return CustomChannelHealthUtil.getFailing(facts.customChannels).map(
      (channel: CustomChannelHealthFact): InstallationHealthFinding => {
        return InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.CustomChannelFailing}-${channel.id}`,
          level: channel.pagesEveryone
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: channel.pagesEveryone
            ? INSTALLATION_HEALTH_CUSTOM_CHANNEL_PAGES_EVERYONE_WORDS
            : catalogue.words,
          fix: catalogue.fix,
          values: {
            name: channel.name,
            reason: channel.reason || "no answer",
          },
          times: channel.failingSince
            ? { since: channel.failingSince }
            : undefined,
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.customChannels,
        });
      },
    );
  }

  /*
   * On-call pages failing across every project in the last hour (#12948):
   * something to fix once at least ON_CALL_PAGES_FAILING_MIN_COUNT failed
   * or never arrived, and at least ON_CALL_PAGES_FAILING_MIN_SHARE of those
   * sent - a few pages to numbers that do not exist are not the server
   * failing - with their top reasons. And on-call policy runs that never
   * started, which paged nobody. Each clears an hour after the failures
   * stop: the counts are read by the minute. Looked into on the Delivery
   * page.
   */
  public static notificationDeliveryFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const delivery: NotificationDeliveryFacts | null | undefined =
      facts.notificationDelivery;

    if (!delivery) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];

    if (NotificationDeliveryLedgerUtil.isOnCallPagesFailing(delivery)) {
      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.OnCallPagesFailing
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.OnCallPagesFailing,
          level: InstallationHealthLevel.Fix,
          title: catalogue.title,
          words: catalogue.words,
          fix: catalogue.fix,
          values: {
            reasons: NotificationDeliveryLedgerUtil.describeFailures(delivery),
          },
          plurals: {
            pages: {
              ...INSTALLATION_HEALTH_ON_CALL_PAGES,
              count: NotificationDeliveryLedgerUtil.getFailures(
                delivery.onCallPagesLastHour,
              ),
            },
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.delivery,
        }),
      );
    }

    if (delivery.policyRunsNotStartedLastHour > 0) {
      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.OnCallPolicyRunsNotStarted
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.OnCallPolicyRunsNotStarted,
          level: InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: catalogue.words,
          fix: catalogue.fix,
          plurals: {
            runs: {
              ...INSTALLATION_HEALTH_ON_CALL_POLICY_RUNS,
              count: delivery.policyRunsNotStartedLastHour,
            },
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.delivery,
        }),
      );
    }

    findings.push(
      ...InstallationHealthUtil.emailReputationFindings(
        delivery.emailReputation,
      ),
    );

    return findings;
  }

  /*
   * The server's own emails of the last 24 hours that its mail service
   * said bounced for good, or that recipients marked as spam (#12950):
   * warned of past the rates mail services review an account at
   * (EmailReputation), and a thing to fix past those they may pause it
   * at, when every email fails at once. Only where the server reads the
   * mail service's events: without them, nothing bounces here.
   */
  public static emailReputationFindings(
    counts: EmailReputationCounts | null | undefined,
  ): Array<InstallationHealthFinding> {
    if (!counts) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];
    const percents: {
      bouncePercent: number | null;
      complaintPercent: number | null;
    } = EmailReputation.getRates(counts);
    const sent: InstallationHealthPlural = {
      ...INSTALLATION_HEALTH_EMAILS,
      count: Math.max(counts.sent, counts.bounced + counts.complained),
    };

    if (
      EmailReputation.isComplaintRateHigh(counts) &&
      percents.complaintPercent !== null
    ) {
      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.EmailComplaintRateHigh
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.EmailComplaintRateHigh,
          level: EmailReputation.isComplaintRateAtPause(counts)
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: catalogue.words,
          fix: catalogue.fix,
          values: {
            rate: EmailReputation.formatRate(percents.complaintPercent),
          },
          plurals: {
            complaints: {
              ...INSTALLATION_HEALTH_EMAILS,
              count: counts.complained,
            },
            sent: sent,
          },
          adminPath: SERVER_SETUP_ADMIN_PATHS.email,
        }),
      );
    }

    if (
      EmailReputation.isBounceRateHigh(counts) &&
      percents.bouncePercent !== null
    ) {
      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.EmailBounceRateHigh
        ];

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.EmailBounceRateHigh,
          level: EmailReputation.isBounceRateAtPause(counts)
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: catalogue.words,
          fix: catalogue.fix,
          values: {
            rate: EmailReputation.formatRate(percents.bouncePercent),
          },
          plurals: {
            bounces: {
              ...INSTALLATION_HEALTH_EMAILS,
              count: counts.bounced,
            },
            sent: sent,
          },
          adminPath: SERVER_SETUP_ADMIN_PATHS.email,
        }),
      );
    }

    return findings;
  }

  /*
   * The Slack or Microsoft Teams app the server runs with, when it does not
   * work (#12944): each problem in its own words, with since when, its fix
   * and the app's guide - an expired Teams client secret, with Entra's
   * code; a Slack signing secret Slack's requests do not match. Read from
   * the server setup checklist's Slack and Microsoft Teams check, which says
   * the same under its row. Worth a look, not something to fix: they are
   * optional, and OneUptime works without them.
   */
  public static workspaceAppFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const check: ServerSetupCheckResult | null = facts.serverSetup
      ? ServerSetupChecklistUtil.getCheck(
          facts.serverSetup,
          ServerSetupCheckId.SlackAndMicrosoftTeams,
        )
      : null;

    return WorkspaceAppHealthUtil.getFindings(check?.workspaceApps).map(
      (finding: WorkspaceAppFinding): InstallationHealthFinding => {
        return InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.WorkspaceAppFailing}-${finding.app}-${finding.problem}`,
          level: InstallationHealthLevel.Warn,
          title: finding.title,
          words: finding.words,
          // The quickstart's own, where the problem's fix names config.env or a Helm value (#13059).
          fix: getInstallKindWords({
            installKind: facts.installKind,
            both: finding.fix,
            byInstallKind:
              INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON[finding.problem],
          }),
          values: finding.values,
          times: finding.times,
          guidePath: finding.guidePath,
        });
      },
    );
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

    // The fix runs them again on this install: the migrate Job's, on Kubernetes (#12889).
    const fixOn: MigrationFixOn = getMigrationFixOn({
      installKind: facts.installKind,
      migrateJob: facts.migrateJob,
      version: facts.version.current,
    });

    if (migrations.failure) {
      return [
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.MigrationFailed,
          level: InstallationHealthLevel.Fix,
          values: {
            name: migrations.failure.name,
            time: InstallationHealthUtil.formatTime(migrations.failure.at),
            reason: migrations.failure.reason,
            ...fixOn.values,
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
          guidePath: INSTALLATION_HEALTH_GUIDES.runMigrationsAgain,
          installKind: fixOn.installKind,
        }),
      ];
    }

    return [
      InstallationHealthUtil.ofCatalogue({
        id: InstallationHealthFindingId.MigrationsPending,
        level: InstallationHealthLevel.Warn,
        values: { count: String(migrations.pending), ...fixOn.values },
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
        guidePath: INSTALLATION_HEALTH_GUIDES.runMigrationsAgain,
        installKind: fixOn.installKind,
      }),
    ];
  }

  /*
   * An upgrade to a newer release that has not finished (#12883): one that
   * stopped - a migration failed, or what applied them went silent - is
   * something to fix, since this release serves until its migrations run;
   * one whose migrations are being applied is worth a look, with the
   * migration it is on and how long it has run. The words and the fix are
   * UpgradeHealthUtil.describe's, the fix the install's own.
   */
  public static upgradeFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const upgrade: InstallationHealthUpgrade | null = facts.upgrade || null;

    if (!upgrade) {
      return [];
    }

    const sentence: UpgradeHealthSentence = UpgradeHealthUtil.describe({
      upgrade: upgrade,
      currentVersion: facts.version.current,
      // How the queue workers read it was installed, or the server (#12793).
      installKind: facts.queueWorkers?.installKind ?? facts.installKind,
      // The chart's migrate Job, whose commands the fix names (#12889).
      migrateJob: facts.migrateJob,
    });
    const id: InstallationHealthFindingId = sentence.isStuck
      ? InstallationHealthFindingId.UpgradeStuck
      : InstallationHealthFindingId.UpgradeInProgress;
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[id];
    const words: string = sentence.words || catalogue.words;
    const plurals: Record<string, InstallationHealthPlural> = {};

    // How long, in the reader's plural: "has run for 9 minutes".
    for (const [key, ms] of Object.entries(sentence.durations)) {
      const amount: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(ms);

      plurals[key] = {
        count: amount.count,
        ...INSTALLATION_HEALTH_BEHIND_BY[amount.unit],
      };
    }

    return [
      InstallationHealthUtil.finding({
        id: id,
        level: sentence.isStuck
          ? InstallationHealthLevel.Fix
          : InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: words,
        // The catalogue's, in the words of this install (#13059), when UpgradeHealth has none.
        fix:
          sentence.fix ||
          InstallationHealthUtil.getFix(
            id,
            facts.queueWorkers?.installKind ?? facts.installKind,
          ),
        values: {
          ...sentence.values,
          // A failure whose time is not known says so, in words.
          ...(words.includes("{{time}}") && !sentence.times["time"]
            ? { time: InstallationHealthUtil.formatTime(null) }
            : {}),
        },
        plurals: Object.keys(plurals).length > 0 ? plurals : undefined,
        times:
          Object.keys(sentence.times).length > 0 ? sentence.times : undefined,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
      }),
    ];
  }

  /*
   * What the latest ClickHouse schema sync could not do (#12891), worth a
   * look: the view it left out, whose telemetry stops filling, first, then
   * what an error kept from being done, then a column whose type differs.
   * The Migrations page lists everything it found.
   */
  public static clickhouseSchemaFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const schema: InstallationHealthClickhouseSchema | null =
      facts.clickhouseSchema || null;

    if (!schema) {
      return [];
    }

    const sentence: ClickhouseSchemaSentence | null =
      MigrationStepsHealthUtil.describeClickhouseSchema(
        schema,
        facts.installKind,
      );

    if (!sentence) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ClickhouseSchemaDrift
      ];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.ClickhouseSchemaDrift,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: sentence.words || catalogue.words,
        fix: sentence.fix || catalogue.fix,
        values: sentence.values,
        times:
          Object.keys(sentence.times).length > 0 ? sentence.times : undefined,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
      }),
    ];
  }

  /*
   * A startup migration that failed and has not run since (#12891): to
   * fix, since what it applies from the environment did not apply. The
   * latest failure is named; the Migrations page lists each.
   */
  public static startupMigrationFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const failure: InstallationHealthStartupMigrationFailure | undefined =
      facts.startupMigrationFailures?.[0];

    if (!failure) {
      return [];
    }

    return [
      InstallationHealthUtil.ofCatalogue({
        id: InstallationHealthFindingId.StartupMigrationFailed,
        level: InstallationHealthLevel.Fix,
        values: {
          name: failure.migrationName,
          time: InstallationHealthUtil.formatTime(failure.attemptedAt),
          reason: failure.errorMessage,
        },
        times: failure.attemptedAt ? { time: failure.attemptedAt } : undefined,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
        // The standalone quickstart's own fix (#13059).
        installKind: facts.installKind,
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
        // The standalone quickstart's own (#13059); the one for both elsewhere.
        fix: InstallationHealthUtil.getFix(
          InstallationHealthFindingId.DatabaseNewerThanApp,
          facts.installKind,
        ),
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

  /*
   * ClickHouse's fullest disk, when it is short of room, and the disk that
   * fills soonest, within two weeks (#12799): one finding a disk, the
   * forecast's when it names the fullest.
   */
  public static diskFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const forecast: InstallationHealthFinding | null =
      InstallationHealthUtil.diskForecastFinding(facts);
    const forecastFindings: Array<InstallationHealthFinding> = forecast
      ? [forecast]
      : [];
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

    if (
      !fullest ||
      fullestFreePercent >= CLICKHOUSE_DISK_WARN_FREE_PERCENT ||
      fullest.name === forecast?.values["disk"]
    ) {
      return forecastFindings;
    }

    const words: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ClickhouseDisk];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.ClickhouseDisk,
        level:
          fullestFreePercent < CLICKHOUSE_DISK_FIX_FREE_PERCENT
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
        title: words.title,
        words: words.words,
        fix: InstallationHealthUtil.clickhouseDiskFix(facts),
        values: {
          disk: fullest.name,
          free: InstallationHealthUtil.formatBytes(fullest.freeInBytes),
          total: InstallationHealthUtil.formatBytes(fullest.totalInBytes),
        },
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
      }),
      ...forecastFindings,
    ];
  }

  /*
   * The ClickHouse disk that fills soonest, when it is forecast to fill
   * within CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS (#12799): when, and at
   * what rate. A fix within CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS, or
   * when the disk is as short of room as the fullest disk's fix.
   */
  private static diskForecastFinding(
    facts: InstallationHealthFacts,
  ): InstallationHealthFinding | null {
    let soonest: {
      disk: InstallationHealthFacts["clickhouseDisks"][number];
      days: number;
      fullAt: string;
    } | null = null;

    for (const disk of facts.clickhouseDisks) {
      const forecast: InstanceCapacityForecast | null | undefined =
        disk.forecast;

      if (
        !forecast ||
        forecast.state !== "days" ||
        !forecast.fullAt ||
        !(forecast.days < CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS) ||
        !(disk.totalInBytes > 0) ||
        !(disk.freeInBytes >= 0)
      ) {
        continue;
      }

      if (!soonest || forecast.days < soonest.days) {
        soonest = { disk: disk, days: forecast.days, fullAt: forecast.fullAt };
      }
    }

    if (!soonest) {
      return null;
    }

    const words: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ClickhouseDiskForecast
      ];
    const freePercent: number =
      (soonest.disk.freeInBytes / soonest.disk.totalInBytes) * 100;
    // What it grows a day to fill: free, over the days it takes.
    const perDay: number =
      soonest.disk.forecast?.perDay && soonest.disk.forecast.perDay > 0
        ? soonest.disk.forecast.perDay
        : soonest.disk.freeInBytes / Math.max(soonest.days, 1 / 24);
    /*
     * The install's resize step and less telemetry; where the install
     * cannot be told, this finding's own words, which name retention too.
     */
    const installFix: string = InstallationHealthUtil.clickhouseDiskFix(facts);
    const fix: string =
      installFix ===
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ClickhouseDisk].fix
        ? words.fix
        : installFix;

    return InstallationHealthUtil.finding({
      id: InstallationHealthFindingId.ClickhouseDiskForecast,
      level:
        soonest.days < CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS ||
        freePercent < CLICKHOUSE_DISK_FIX_FREE_PERCENT
          ? InstallationHealthLevel.Fix
          : InstallationHealthLevel.Warn,
      title: words.title,
      words: words.words,
      fix: fix,
      values: {
        disk: soonest.disk.name,
        free: InstallationHealthUtil.formatBytes(soonest.disk.freeInBytes),
        total: InstallationHealthUtil.formatBytes(soonest.disk.totalInBytes),
        rate: InstallationHealthUtil.formatBytes(perDay),
      },
      plurals: {
        days: {
          ...INSTALLATION_HEALTH_BEHIND_BY.day,
          count: Math.max(Math.floor(soonest.days), 1),
        },
      },
      times: { date: soonest.fullAt },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
      guidePath: INSTALLATION_HEALTH_GUIDES.clickhouseDiskForecast,
    });
  }

  /*
   * ClickHouse's disk's fix (#12783): the Helm value that sizes its volume,
   * or the Docker Compose server's own disk, as the server was installed
   * (facts.installKind, #12793) or, where that is not told, as the server's
   * Backups check says; the catalogue's when neither can tell. The
   * standalone quickstart's server disk has words of its own (#13059).
   */
  private static clickhouseDiskFix(facts: InstallationHealthFacts): string {
    const installKind: ServerInstallKind | undefined =
      facts.installKind === ServerInstallKind.Kubernetes ||
      facts.installKind === ServerInstallKind.DockerCompose ||
      facts.installKind === ServerInstallKind.DockerComposeQuickstart
        ? facts.installKind
        : facts.serverSetup?.checks.find((check: ServerSetupCheckResult) => {
            return check.id === ServerSetupCheckId.Backups;
          })?.installKind;

    if (installKind === ServerInstallKind.Kubernetes) {
      return INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.kubernetes;
    }

    if (installKind === ServerInstallKind.DockerCompose) {
      return INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerCompose;
    }

    if (installKind === ServerInstallKind.DockerComposeQuickstart) {
      return INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerComposeQuickstart;
    }

    return INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ClickhouseDisk]
      .fix;
  }

  /*
   * The queue furthest behind, when one is. A queue no server works is not
   * behind: queueWorkerFindings names it. Its fix names who works the queue
   * on this install (#12927), and its guide is one every edition can open.
   * Every queue behind, by how long its oldest job has waited, once the
   * reader asks how long (#12931).
   */
  public static queueFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (facts.queueWaits) {
      return InstallationHealthUtil.queueWaitFindings(facts, facts.queueWaits);
    }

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
        // How long jobs wait, on the Community Edition (#12932).
        adminPath: InstallationHealthUtil.getQueuesAdminPath(
          facts,
          INSTALLATION_HEALTH_ADMIN_PATHS.capacity,
        ),
        guidePath: INSTALLATION_HEALTH_GUIDES.queueWorkers,
      }),
    ];
  }

  /*
   * The page a queue's finding links to: the Background Queues page, whose
   * queue table only the Enterprise Edition has, or the given page of every
   * edition on the Community Edition (#12932). The jobs that failed are on
   * Background Queues of every edition, so their finding links there
   * itself (#13558).
   */
  public static getQueuesAdminPath(
    facts: InstallationHealthFacts,
    communityPath: string,
  ): string {
    return facts.isEnterpriseEdition === false
      ? communityPath
      : INSTALLATION_HEALTH_ADMIN_PATHS.queues;
  }

  /*
   * The queue whose jobs keep failing now - ten failures or more in the
   * last 15 minutes, counted by job name, the jobs that remove themselves
   * when done too (#12932) - with the job that failed last and why, and
   * the other queues failing now. Worth a look: OneUptime works, but what
   * those jobs do does not happen. A queue whose failures could not be
   * read is never said to be failing.
   */
  public static queueJobFailureFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const words: QueueJobFailureFindingWords | null =
      QueueJobFailuresHealthUtil.getFailingWords(facts.queues);

    if (!words) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.BackgroundJobsFailing
      ];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.BackgroundJobsFailing,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: words.words,
        fix: catalogue.fix,
        values: words.values,
        plurals: words.plurals,
        /*
         * The jobs that failed, on Background Queues of every edition
         * (#13558): above why the queues' kept jobs failed.
         */
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
        guidePath: INSTALLATION_HEALTH_GUIDES.backgroundJobsFailing,
      }),
    ];
  }

  /*
   * Audit log entries ClickHouse did not store (#12933): while the audit
   * log's queue keeps failed jobs, each holding one entry or more that is
   * stored nowhere else. Worth a look: OneUptime works, but the audit log
   * misses them until a master admin retries them - on the first page of
   * OneUptime Health, where this finding offers it, or on Background
   * Queues. Nothing is said where the queue's count was not read.
   */
  public static auditLogEntryFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const kept: number = QueueFailedJobsHealthUtil.getAuditLogWritesKept(
      facts.queues,
    );

    if (kept === 0) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.AuditLogEntriesNotStored
      ];

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.AuditLogEntriesNotStored,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: catalogue.words,
        fix: catalogue.fix,
        plurals: {
          entries: { count: kept, ...INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES },
        },
        adminPath: InstallationHealthUtil.getQueuesAdminPath(
          facts,
          INSTALLATION_HEALTH_ADMIN_PATHS.overview,
        ),
        guidePath: INSTALLATION_HEALTH_GUIDES.auditLogEntriesNotStored,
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
          facts.installKind,
        );

      findings.push(
        InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.NoQueueWorkers,
          level: words.isFix
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title: catalogue.title,
          words: words.words,
          // The catalogue's, in the words of this install where it has its own (#13059).
          fix: fix
            ? fix.fix
            : InstallationHealthUtil.getFix(
                InstallationHealthFindingId.NoQueueWorkers,
                facts.queueWorkers?.installKind ?? facts.installKind,
              ),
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
   * The scheduled jobs that have not run for three of their intervals,
   * those whose last runs failed, and those whose last runs were skipped
   * (#12929): beside the queues' findings. The first two are something to
   * fix when a critical job - paging, escalations, heartbeat checks - is
   * among them. A job that does not run on a queue no server works, or
   * whose scheduled jobs are all late, is left out: the queue's finding
   * says so, and why.
   */
  public static scheduledJobFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (!facts.scheduledJobs) {
      return [];
    }

    const stalledQueues: Array<string> = facts.queues
      .filter((queue: InstallationHealthQueue): boolean => {
        return (
          queue.workers === 0 ||
          (typeof queue.overdue === "number" && queue.overdue > 0)
        );
      })
      .map((queue: InstallationHealthQueue): string => {
        return queue.name;
      });

    const found: Array<{
      id: InstallationHealthFindingId;
      words: ScheduledJobFindingWords | null;
    }> = [
      {
        id: InstallationHealthFindingId.ScheduledJobNotRunning,
        words: ScheduledJobsHealthUtil.getNotRunningWords(
          facts.scheduledJobs,
          stalledQueues,
        ),
      },
      {
        id: InstallationHealthFindingId.ScheduledJobFailing,
        words: ScheduledJobsHealthUtil.getFailingWords(facts.scheduledJobs),
      },
      {
        id: InstallationHealthFindingId.ScheduledJobSkipped,
        words: ScheduledJobsHealthUtil.getSkippedWords(facts.scheduledJobs),
      },
    ];

    return found
      .filter(
        (entry: {
          words: ScheduledJobFindingWords | null;
        }): entry is {
          id: InstallationHealthFindingId;
          words: ScheduledJobFindingWords;
        } => {
          return Boolean(entry.words);
        },
      )
      .map(
        (entry: {
          id: InstallationHealthFindingId;
          words: ScheduledJobFindingWords;
        }): InstallationHealthFinding => {
          const catalogue: { title: string; words: string; fix: string } =
            INSTALLATION_HEALTH_WORDS[entry.id];

          return InstallationHealthUtil.finding({
            id: entry.id,
            level: entry.words.isFix
              ? InstallationHealthLevel.Fix
              : InstallationHealthLevel.Warn,
            title: catalogue.title,
            words: entry.words.words,
            fix: catalogue.fix,
            values: entry.words.values,
            plurals: entry.words.plurals,
            times: entry.words.times,
            adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.scheduledJobs,
            guidePath: INSTALLATION_HEALTH_GUIDES.scheduledJobs,
          });
        },
      );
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
        // The standalone quickstart's own (#13059), read as its guide is.
        fix: InstallationHealthUtil.getFix(
          InstallationHealthFindingId.SelfHeartbeatNotTaken,
          facts.queueWorkers?.installKind ?? facts.installKind,
        ),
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
   * What the scheduled doctor saw from the host and from the cluster, and
   * that its reports stopped (#12820, HostChecks): a finding of each kind
   * of its last reports, in the doctor's own words and with its fix, and
   * none the server says itself - one of the catalogue's ids, or a step of
   * the setup checklist.
   */
  public static hostCheckFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const serverIds: Array<string> = Object.values(InstallationHealthFindingId);
    const findingIds: Record<
      HostChecksSource,
      {
        check: InstallationHealthFindingId;
        overdue: InstallationHealthFindingId;
      }
    > = {
      [HostChecksSource.Host]: {
        check: InstallationHealthFindingId.HostCheck,
        overdue: InstallationHealthFindingId.HostChecksOverdue,
      },
      [HostChecksSource.Cluster]: {
        check: InstallationHealthFindingId.ClusterCheck,
        overdue: InstallationHealthFindingId.ClusterChecksOverdue,
      },
    };

    return HostChecksUtil.getFindings({
      facts: facts.hostChecks || [],
      isServerFinding: (id: string): boolean => {
        return serverIds.includes(id) || id.startsWith("setup-");
      },
    }).map((say: HostCheckFindingSay): InstallationHealthFinding => {
      const level: InstallationHealthLevel =
        say.level === "fix"
          ? InstallationHealthLevel.Fix
          : InstallationHealthLevel.Warn;

      if (say.kind === "overdue") {
        return InstallationHealthUtil.ofCatalogue({
          id: findingIds[say.source].overdue,
          level: level,
          plurals: {
            every: HostChecksUtil.getEvery(say.everyMinutes || 0),
          },
          times: { time: say.receivedAt || "" },
        });
      }

      const catalogue: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[findingIds[say.source].check];

      return InstallationHealthUtil.finding({
        id: say.id,
        level: level,
        title: catalogue.title,
        words: catalogue.words,
        fix: say.fix || catalogue.fix,
        values: { findings: say.findings || "" },
      });
    });
  }

  /*
   * The server's own processes (#12763): a host that keeps restarting -
   * something to fix from PROCESS_RESTARTS_FIX_COUNT restarts an hour - a
   * heap near its limit, an event loop blocked, a role no process reports
   * any more. Worded, and their fixes given for the install, by
   * ProcessHealth; nothing when the processes could not be read.
   */
  public static processFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const ids: Record<ProcessFindingKind, InstallationHealthFindingId> = {
      [ProcessFindingKind.Restarting]:
        InstallationHealthFindingId.ProcessRestarting,
      [ProcessFindingKind.HeapPressure]:
        InstallationHealthFindingId.ProcessHeapPressure,
      [ProcessFindingKind.EventLoopBlocked]:
        InstallationHealthFindingId.ProcessEventLoopBlocked,
      [ProcessFindingKind.RoleMissing]:
        InstallationHealthFindingId.ProcessRoleMissing,
      [ProcessFindingKind.MixedVersions]:
        InstallationHealthFindingId.ProcessMixedVersions,
      [ProcessFindingKind.SettingsDiffer]:
        InstallationHealthFindingId.ProcessSettingsDiffer,
    };
    // What the processes do not agree on is in the Versions guide (#12772).
    const isMismatch: (kind: ProcessFindingKind) => boolean = (
      kind: ProcessFindingKind,
    ): boolean => {
      return (
        kind === ProcessFindingKind.MixedVersions ||
        kind === ProcessFindingKind.SettingsDiffer
      );
    };

    return ProcessHealthUtil.getFindingSpecs(facts.processes).map(
      (spec: ProcessFindingSpec): InstallationHealthFinding => {
        return InstallationHealthUtil.finding({
          id: spec.id,
          level: spec.isFix
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
          title: INSTALLATION_HEALTH_WORDS[ids[spec.kind]].title,
          words: spec.words,
          fix: spec.fix,
          values: spec.values,
          plurals: spec.plurals,
          times: spec.times,
          adminPath:
            spec.kind === ProcessFindingKind.MixedVersions
              ? INSTALLATION_HEALTH_ADMIN_PATHS.versions
              : INSTALLATION_HEALTH_ADMIN_PATHS.processes,
          guidePath: isMismatch(spec.kind)
            ? INSTALLATION_HEALTH_GUIDES.versions
            : INSTALLATION_HEALTH_GUIDES.processes,
          // Each setting's row in Settings > Configuration, with its value in each role (#12880).
          links:
            spec.kind === ProcessFindingKind.SettingsDiffer
              ? InstallationHealthUtil.settingLinksOf(
                  (spec.values["settings"] || "").split("; "),
                )
              : undefined,
        });
      },
    );
  }

  /*
   * Each connected global probe a minor release or more from this server's,
   * or whose replicas have run different releases side by side (#12772,
   * ComponentVersions): OneUptime updates the probes it runs only when
   * their rollout succeeds, and never one started by hand. Worth a look,
   * naming both releases and each replica with its own. The probes get
   * GLOBAL_PROBE_RELEASE_GRACE_MS from the server's start on a release to
   * follow it, read from its processes; nothing while the server runs a
   * test or pre-release build.
   */
  public static globalProbeReleaseFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const releases: InstallationHealthGlobalProbeReleases | null | undefined =
      facts.globalProbeReleases;

    if (!releases || releases.probes.length === 0) {
      return [];
    }

    const nowMs: number = Date.parse(releases.checkedAt);

    if (!Number.isFinite(nowMs)) {
      return [];
    }

    const replicasOf: Map<string, Array<GlobalProbeReplicaRead>> = new Map<
      string,
      Array<GlobalProbeReplicaRead>
    >();

    for (const probe of facts.probeFleetDiagnostics?.probes || []) {
      replicasOf.set(
        probe.probeId,
        probe.replicas.map(
          (replica: ProbeReplicaDiagnostics): GlobalProbeReplicaRead => {
            return {
              hostname: replica.hostname,
              reportedVersion: replica.reportedVersion,
              reportedAt: replica.reportedAt,
              uptimeSeconds: replica.uptimeSeconds,
            };
          },
        ),
      );
    }

    // Since when this server's release runs here: its earliest process on it.
    const sinceMs: Array<number> = (facts.processes?.running || [])
      .filter((view: ProcessView): boolean => {
        return view.version === facts.version.current;
      })
      .map((view: ProcessView): number => {
        return Date.parse(view.startedAt);
      })
      .filter((time: number): boolean => {
        return Number.isFinite(time);
      });
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.GlobalProbeRelease];
    const fix: string = ComponentVersionsUtil.getGlobalProbeReleaseFix(
      releases.installKind,
    );

    return ComponentVersionsUtil.getGlobalProbeReleaseSpecs({
      serverVersion: facts.version.current,
      serverReleaseSince:
        sinceMs.length > 0
          ? new Date(Math.min(...sinceMs)).toISOString()
          : null,
      nowMs: nowMs,
      probes: releases.probes,
      replicasOf: (probeId: string): Array<GlobalProbeReplicaRead> => {
        return replicasOf.get(probeId) || [];
      },
    }).map((spec: GlobalProbeReleaseSpec): InstallationHealthFinding => {
      return InstallationHealthUtil.finding({
        id: spec.id,
        level: InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: spec.words,
        fix: fix,
        values: spec.values,
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.versions,
        guidePath: INSTALLATION_HEALTH_GUIDES.versions,
      });
    });
  }

  /*
   * Each queue the workers are behind on (QueueBacklog, #12931): its oldest
   * job has waited past the queue's own limit - the Capacity check's, so
   * the two agree - worth a look, and something to fix after an hour, the
   * one furthest past its limit first, with how many jobs wait. A queue
   * whose wait could not be read is judged by its count. Each is
   * "queue-backlog-<queue>", and its fix is this install's setting for the
   * workers (getQueueBacklogFix), or what the jobs wait on first.
   */
  private static queueWaitFindings(
    facts: InstallationHealthFacts,
    waits: Array<QueueWaitReading>,
  ): Array<InstallationHealthFinding> {
    const words: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.QueueBacklog];
    const isPostgresNearConnectionLimit: boolean =
      InstallationHealthUtil.postgresHealthFindings(facts).some(
        (finding: InstallationHealthFinding): boolean => {
          return finding.id === InstallationHealthFindingId.PostgresConnections;
        },
      );
    const isClickhouseRefusingInserts: boolean =
      InstallationHealthUtil.clickhouseHealthFindings(facts).some(
        (finding: InstallationHealthFinding): boolean => {
          return (
            finding.id ===
            InstallationHealthFindingId.ClickhouseInsertBackpressure
          );
        },
      );
    const fixOf: (queue: string) => {
      fix: string;
      values: Record<string, string>;
    } = (queue: string): { fix: string; values: Record<string, string> } => {
      return (
        getQueueBacklogFix({
          queue: queue,
          installKind: facts.installKind,
          runBy: facts.queueJobsRunBy,
          isPostgresNearConnectionLimit: isPostgresNearConnectionLimit,
          isClickhouseRefusingInserts: isClickhouseRefusingInserts,
          hasTelemetryWriters: Boolean(facts.queueWorkers?.hasTelemetryWriters),
          // A critical queue's is the critical workers' (#12914).
          criticalWorkerQueues: facts.queueWorkers?.criticalWorkerQueues,
        }) || {
          fix:
            QueueWorkersHealthUtil.getBacklogFix(facts.queueWorkers, queue) ||
            InstallationHealthUtil.getFix(
              InstallationHealthFindingId.QueueBacklog,
              facts.installKind,
            ),
          values: {},
        }
      );
    };

    // A queue no server works is not behind: queueWorkerFindings names it (#12927).
    const unworked: Set<string> = new Set<string>(
      facts.queues
        .filter((queue: InstallationHealthQueue): boolean => {
          return queue.workers === 0;
        })
        .map((queue: InstallationHealthQueue): string => {
          return queue.name;
        }),
    );

    const byWait: Array<InstallationHealthFinding> = getQueuesBehind({
      waits: waits.filter((reading: QueueWaitReading): boolean => {
        return !unworked.has(reading.queue);
      }),
      counts: facts.queues,
      // Past it, a Telemetry batch is lost (#12768).
      telemetryBodyLifetimeSeconds: facts.telemetryBodyLifetimeSeconds,
    }).map((queue: QueueBehind): InstallationHealthFinding => {
      const waited: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
        queue.oldestWaitingMs,
      );
      const fix: { fix: string; values: Record<string, string> } = fixOf(
        queue.queue,
      );
      const waitedWords: { withCount: string; withoutCount: string } =
        queue.isLosingTelemetry
          ? INSTALLATION_HEALTH_TELEMETRY_QUEUE_LOSING_WORDS
          : INSTALLATION_HEALTH_QUEUE_WAITED_WORDS;
      const lifetime: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
        (facts.telemetryBodyLifetimeSeconds ||
          TELEMETRY_BODY_LIFETIME_SECONDS) * 1000,
      );

      return InstallationHealthUtil.finding({
        id: `${InstallationHealthFindingId.QueueBacklog}-${queue.queue}`,
        level: queue.isFix
          ? InstallationHealthLevel.Fix
          : InstallationHealthLevel.Warn,
        title: words.title,
        words:
          queue.waiting !== null
            ? waitedWords.withCount
            : waitedWords.withoutCount,
        fix: fix.fix,
        values: {
          queue: queue.queue,
          ...(queue.waiting !== null ? { count: String(queue.waiting) } : {}),
          ...fix.values,
        },
        plurals: {
          waited: {
            count: waited.count,
            ...INSTALLATION_HEALTH_BEHIND_BY[waited.unit],
          },
          ...(queue.isLosingTelemetry
            ? {
                lifetime: {
                  count: lifetime.count,
                  ...INSTALLATION_HEALTH_BEHIND_BY[lifetime.unit],
                },
              }
            : {}),
        },
        /*
         * How long jobs wait: the Background Queues page, or Capacity on
         * the Community Edition, which has no such page (#12768).
         */
        adminPath: InstallationHealthUtil.getQueuesAdminPath(
          facts,
          INSTALLATION_HEALTH_ADMIN_PATHS.capacity,
        ),
        guidePath: INSTALLATION_HEALTH_GUIDES.queueWorkers,
      });
    });

    const waitRead: Set<string> = getQueuesWaitRead(waits);
    const byCount: Array<InstallationHealthFinding> = facts.queues
      .filter((queue: { name: string; waiting: number }): boolean => {
        return (
          !waitRead.has(queue.name) &&
          !unworked.has(queue.name) &&
          queue.waiting > QUEUE_BACKLOG_LIMIT
        );
      })
      .sort(
        (
          a: { name: string; waiting: number },
          b: { name: string; waiting: number },
        ): number => {
          return b.waiting - a.waiting;
        },
      )
      .map(
        (queue: {
          name: string;
          waiting: number;
        }): InstallationHealthFinding => {
          const fix: { fix: string; values: Record<string, string> } = fixOf(
            queue.name,
          );

          return InstallationHealthUtil.finding({
            id: `${InstallationHealthFindingId.QueueBacklog}-${queue.name}`,
            level: InstallationHealthLevel.Warn,
            title: words.title,
            words: words.words,
            fix: fix.fix,
            values: {
              count: String(queue.waiting),
              queue: queue.name,
              ...fix.values,
            },
            adminPath: InstallationHealthUtil.getQueuesAdminPath(
              facts,
              INSTALLATION_HEALTH_ADMIN_PATHS.capacity,
            ),
            guidePath: INSTALLATION_HEALTH_GUIDES.queueWorkers,
          });
        },
      );

    return [...byWait, ...byCount];
  }

  /*
   * Telemetry OneUptime accepted and then lost in the last day, one finding
   * a reason, each with its fix and the page it is fixed on: something to
   * fix while the latest loss is under half an hour old, worth a look until
   * a day after it (#12761). Then when OneUptime was not receiving: a time
   * going on now is something to fix, naming the datastores that do not
   * answer; those that ended in the last day are worth a look. A record
   * that could not be read says so, never nothing: an empty one has no
   * finding.
   */
  public static receivingFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const history: ReceivingHistory | null | undefined = facts.receivingHistory;

    if (history === undefined) {
      return [];
    }

    if (history === null) {
      // While PostgreSQL does not answer, its own finding says why.
      return facts.isPostgresConnected
        ? [
            InstallationHealthUtil.ofCatalogue({
              id: InstallationHealthFindingId.ReceivingUnchecked,
              level: InstallationHealthLevel.Warn,
              guidePath: RECEIVING_HISTORY_GUIDE,
            }),
          ]
        : [];
    }

    const findings: Array<InstallationHealthFinding> =
      ReceivingHistoryUtil.getTelemetryLost(history).map(
        (verdict: TelemetryLostVerdict): InstallationHealthFinding => {
          return InstallationHealthUtil.telemetryLostFinding(
            verdict,
            facts.installKind,
          );
        },
      );

    const notReceiving: NotReceivingVerdict | null =
      ReceivingHistoryUtil.getNotReceiving(history);

    if (notReceiving) {
      findings.push(
        InstallationHealthUtil.notReceivingFinding(facts, notReceiving),
      );
    }

    return findings;
  }

  /*
   * `installKind`: how the server was installed, for a reason whose fix
   * has an install's own words (ReceivingHistoryUtil.getTelemetryLostFix,
   * the standalone quickstart's, #13059).
   */
  private static telemetryLostFinding(
    verdict: TelemetryLostVerdict,
    installKind: ServerInstallKind | null | undefined,
  ): InstallationHealthFinding {
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.TelemetryLost];
    const words: { words: string; fix: string } = verdict.reason
      ? TELEMETRY_LOST_WORDS[verdict.reason]
      : catalogue;
    // The queues the queue's Valkey held jobs in when it lost them (#12773).
    const lostQueues: string | null =
      verdict.reason === TelemetryIngestLossReason.QueueLost &&
      verdict.lostQueues
        ? describeLostQueueJobs(verdict.lostQueues)
        : null;

    return InstallationHealthUtil.finding({
      id: verdict.reason
        ? `${InstallationHealthFindingId.TelemetryLost}-${verdict.reason}`
        : InstallationHealthFindingId.TelemetryLost,
      level: verdict.isRecent
        ? InstallationHealthLevel.Fix
        : InstallationHealthLevel.Warn,
      title: catalogue.title,
      words: lostQueues ? TELEMETRY_LOST_QUEUES_WORDS : words.words,
      fix: verdict.reason
        ? ReceivingHistoryUtil.getTelemetryLostFix(verdict.reason, installKind)
        : catalogue.fix,
      ...(lostQueues ? { values: { queues: lostQueues } } : {}),
      times: {
        from: verdict.startsAt.toISOString(),
        to: verdict.endsAt.toISOString(),
      },
      adminPath: InstallationHealthUtil.getTelemetryLostPage(verdict.reason),
      guidePath: RECEIVING_HISTORY_GUIDE,
    });
  }

  // Where a loss is fixed: the datastore its reason is about.
  public static getTelemetryLostPage(
    reason: TelemetryIngestLossReason | null,
  ): string | null {
    switch (reason) {
      case TelemetryIngestLossReason.StorageRefused:
        return INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse;
      case TelemetryIngestLossReason.QueueLost:
        return INSTALLATION_HEALTH_ADMIN_PATHS.redis;
      case TelemetryIngestLossReason.BodyExpired:
        return INSTALLATION_HEALTH_ADMIN_PATHS.queues;
      case TelemetryIngestLossReason.ScrubRulesUnreadable:
        return INSTALLATION_HEALTH_ADMIN_PATHS.postgres;
      default:
        return null;
    }
  }

  private static notReceivingFinding(
    facts: InstallationHealthFacts,
    verdict: NotReceivingVerdict,
  ): InstallationHealthFinding {
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.NotReceiving];
    const behindBy: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
      verdict.totalMs,
    );
    const duration: InstallationHealthPlural = {
      count: behindBy.count,
      ...INSTALLATION_HEALTH_BEHIND_BY[behindBy.unit],
    };

    if (verdict.isOngoing) {
      // What does not answer now: a process records that it receives only while each does.
      const datastores: Array<string> = [
        !facts.isPostgresConnected ? "PostgreSQL" : null,
        !facts.isClickhouseConnected ? "ClickHouse" : null,
        !facts.isValkeyConnected ? "Valkey" : null,
        facts.isQueueValkeySeparate && facts.isQueueValkeyConnected === false
          ? "Queue Valkey"
          : null,
      ].filter((name: string | null): name is string => {
        return Boolean(name);
      });

      return InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.NotReceiving,
        level: InstallationHealthLevel.Fix,
        title: catalogue.title,
        words: NOT_RECEIVING_WORDS.ongoing,
        fix:
          datastores.length > 0
            ? NOT_RECEIVING_WORDS.ongoingDatastoresFix
            : ReceivingHistoryUtil.getNotReceivingFix(facts.installKind),
        values:
          datastores.length > 0 ? { datastores: datastores.join(", ") } : {},
        plurals: { duration: duration },
        times: { from: verdict.startsAt.toISOString() },
        guidePath: RECEIVING_HISTORY_GUIDE,
      });
    }

    return InstallationHealthUtil.finding({
      id: InstallationHealthFindingId.NotReceiving,
      level: InstallationHealthLevel.Warn,
      title: catalogue.title,
      words: verdict.count > 1 ? NOT_RECEIVING_WORDS.several : catalogue.words,
      fix: catalogue.fix,
      plurals:
        verdict.count > 1
          ? {
              times: { count: verdict.count, ...NOT_RECEIVING_TIMES },
              duration: duration,
            }
          : { duration: duration },
      times: {
        from: verdict.startsAt.toISOString(),
        to: verdict.endsAt.toISOString(),
      },
      guidePath: RECEIVING_HISTORY_GUIDE,
    });
  }

  /*
   * The telemetry OneUptime refuses now for the telemetry queue's sake
   * (#12764). Every project's, while the Valkey that holds the queue is at
   * TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT of its memory or above:
   * something to fix, from what the processes that take telemetry say or
   * from Health's own reading of that Valkey. Then each refused project's
   * signal, worth a look, naming the project, the signal, about how many of
   * its batches wait and the limit - one finding however many processes
   * refuse it, for the TELEMETRY_REFUSED_LISTED_PROJECTS projects with the
   * most waiting, and one more counting the rest. This release's own
   * (#15526): every project's on the hosts whose processes' buffer on disk
   * is nearly full, something to fix; each project holding most of a
   * half-full buffer, worth a look, the largest share first, and one more
   * counting those past the named. What the processes say that could not be
   * read is said, never "nothing refused".
   */
  public static telemetryRefusedFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const refusals: TelemetryIngestRefusals | null | undefined =
      facts.telemetryIngestRefusals;

    if (refusals === undefined) {
      return [];
    }

    const findings: Array<InstallationHealthFinding> = [];
    const isQueueValkeySeparate: boolean = Boolean(facts.isQueueValkeySeparate);
    const refusingAll: TelemetryRefusedAllVerdict | null =
      TelemetryRefusalsUtil.getRefusingAll({
        refusals: refusals,
        queueValkey: isQueueValkeySeparate
          ? facts.queueValkeyHealth
          : facts.valkeyHealth,
        isQueueValkeySeparate: isQueueValkeySeparate,
      });

    if (refusingAll) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.TelemetryRefusedAll,
          level: InstallationHealthLevel.Fix,
          values: {
            instance: refusingAll.instance,
            percent: String(refusingAll.percent),
            limit: String(refusingAll.limitPercent),
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
          // The standalone quickstart's own fix (#13059).
          installKind: facts.installKind,
        }),
      );
    }

    if (!refusals || !refusals.isRead) {
      /*
       * While Valkey does not answer, its own finding says why; while every
       * project's telemetry is refused, one project's refusal adds nothing.
       */
      if (facts.isValkeyConnected && !refusingAll) {
        findings.push(
          InstallationHealthUtil.ofCatalogue({
            id: InstallationHealthFindingId.TelemetryRefusedUnchecked,
            level: InstallationHealthLevel.Warn,
          }),
        );
      }

      return findings;
    }

    const buffer: TelemetryRefusedBufferVerdict | null =
      TelemetryRefusalsUtil.getRefusingAllForBuffer(refusals);

    if (buffer) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.TelemetryRefusedBuffer,
          level: InstallationHealthLevel.Fix,
          values: {
            hosts: buffer.hosts,
            percent: String(buffer.percent),
            limit: String(buffer.limitPercent),
            release: String(buffer.releasePercent),
          },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
          // The standalone quickstart's own fix (#13059).
          installKind: facts.installKind,
        }),
      );
    }

    const projects: {
      listed: Array<TelemetryIngestRefusedProject>;
      moreProjects: number;
    } = TelemetryRefusalsUtil.getListedProjects(refusals);
    const projectWords: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.TelemetryRefusedProject
      ];

    for (const project of projects.listed) {
      findings.push(
        InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.TelemetryRefusedProject}-${project.projectId}-${project.signal}`,
          level: InstallationHealthLevel.Warn,
          title: projectWords.title,
          words: projectWords.words,
          fix: InstallationHealthUtil.getFix(
            InstallationHealthFindingId.TelemetryRefusedProject,
            facts.installKind,
          ),
          values: { project: project.projectName || project.projectId },
          plurals: {
            batches: {
              count: project.estimatedQueuedBatches,
              ...TELEMETRY_REFUSED_BATCHES[project.signal],
            },
            limit: {
              count: project.projectQueueLimit,
              ...TELEMETRY_REFUSED_LIMIT,
            },
          },
          adminPath: getTelemetryRefusedProjectPath(project.projectId),
        }),
      );
    }

    if (projects.moreProjects > 0) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.TelemetryRefusedMoreProjects,
          level: InstallationHealthLevel.Warn,
          plurals: {
            projects: {
              count: projects.moreProjects,
              ...TELEMETRY_REFUSED_MORE_PROJECTS,
            },
          },
          adminPath: TELEMETRY_REFUSED_PROJECTS_PATH,
        }),
      );
    }

    const bufferProjects: {
      listed: Array<TelemetryIngestWalRefusedProject>;
      moreProjects: number;
    } = TelemetryRefusalsUtil.getListedBufferProjects(refusals);
    const bufferProjectWords: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.TelemetryRefusedBufferProject
      ];

    for (const project of bufferProjects.listed) {
      findings.push(
        InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.TelemetryRefusedBufferProject}-${project.projectId}`,
          level: InstallationHealthLevel.Warn,
          title: bufferProjectWords.title,
          words: bufferProjectWords.words,
          fix: bufferProjectWords.fix,
          values: {
            project: project.projectName || project.projectId,
            share: String(project.sharePercent),
            limit: String(project.shareLimitPercent),
          },
          adminPath: getTelemetryRefusedProjectPath(project.projectId),
        }),
      );
    }

    if (bufferProjects.moreProjects > 0) {
      findings.push(
        InstallationHealthUtil.ofCatalogue({
          id: InstallationHealthFindingId.TelemetryRefusedBufferMoreProjects,
          level: InstallationHealthLevel.Warn,
          plurals: {
            projects: {
              count: bufferProjects.moreProjects,
              ...TELEMETRY_REFUSED_MORE_PROJECTS,
            },
          },
          adminPath: TELEMETRY_REFUSED_PROJECTS_PATH,
        }),
      );
    }

    return findings;
  }

  /*
   * Whether the clock of the app that checked agrees with each datastore's
   * it reached (#12781, ClockSkew): the pair furthest apart, by what its
   * reading proves - never by a slow read - is worth a look past
   * CLOCK_SKEW_WARN_MS and something to fix past CLOCK_SKEW_FIX_MS, naming
   * the datastore, which clock is ahead and by how much. Clocks that could
   * not be read are said, never taken for clocks that agree.
   */
  public static clockFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (facts.clockReadings === undefined) {
      return [];
    }

    const readings: Array<ClockReading> | null = ClockSkewUtil.parseReadings(
      facts.clockReadings,
    );

    if (!readings || readings.length === 0) {
      // While no datastore answers, their own findings say why.
      const isAnyDatastoreConnected: boolean =
        facts.isPostgresConnected ||
        facts.isClickhouseConnected ||
        facts.isValkeyConnected ||
        (Boolean(facts.isQueueValkeySeparate) &&
          facts.isQueueValkeyConnected === true);

      return isAnyDatastoreConnected
        ? [
            InstallationHealthUtil.ofCatalogue({
              id: InstallationHealthFindingId.ClockSkewUnchecked,
              level: InstallationHealthLevel.Warn,
            }),
          ]
        : [];
    }

    const verdict: ClockSkewVerdict | null = ClockSkewUtil.getVerdict(readings);

    if (!verdict) {
      return [];
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ClockSkew];
    const amount: ClockSkewAmount = ClockSkewUtil.getAmount(verdict.skewMs);

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.ClockSkew,
        level: verdict.isFix
          ? InstallationHealthLevel.Fix
          : InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: verdict.isAppAhead ? catalogue.words : CLOCK_SKEW_BEHIND_WORDS,
        fix: catalogue.fix,
        values: { datastore: CLOCK_SOURCE_NAMES[verdict.source] },
        plurals: {
          amount: {
            count: amount.count,
            ...(amount.unit === "second"
              ? CLOCK_SKEW_SECONDS
              : INSTALLATION_HEALTH_BEHIND_BY[amount.unit]),
          },
        },
      }),
    ];
  }

  /*
   * Each global probe that is behind, the one behind longest first: worth
   * a look, since its monitors are checked, if less often than set (#9488),
   * and the same of its network devices (#9499), each with its own fix. A
   * probe that does not report at all is globalProbeDisconnectedFindings'
   * while another reports (#12953), and the server setup checklist's while
   * none does.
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
        /*
         * The setting it reads, to raise in place. The standalone quickstart
         * reads only probe-1's, GLOBAL_PROBE_1_* (#13059): a probe set by
         * another's is not one it runs, and reads as one run by hand there.
         */
        const ownSetting: string | null =
          composeSetting &&
          (facts.installKind !== ServerInstallKind.DockerComposeQuickstart ||
            isQuickstartProbeSetting(composeSetting))
            ? composeSetting
            : null;
        // Its fix in the words of this install (#12793).
        const installFix: string = InstallationHealthUtil.getFix(
          findingId,
          facts.installKind,
        );
        const sizedFix: InstallationHealthDevicePollFix | null =
          work === ProbeBehindWork.DevicePolls && !isWorkRefused
            ? InstallationHealthUtil.getDevicePollFix(
                probe.capacity,
                composeSetting,
                probe.helm,
                facts.installKind,
              )
            : null;
        // In the standalone quickstart's own words there (#13059).
        const ownFix: string | null = ownSetting
          ? work === ProbeBehindWork.DevicePolls
            ? getInstallKindWords({
                installKind: facts.installKind,
                both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePolls,
                byInstallKind:
                  INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.devicePolls,
              })
            : getInstallKindWords({
                installKind: facts.installKind,
                both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.monitorChecks,
                byInstallKind:
                  INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.monitorChecks,
              })
          : null;
        /*
         * The chart's probe, or one run by hand, in its own words (#12962),
         * on this install (#13059). One set by settings the quickstart does
         * not read is one run by hand.
         */
        const deployedFix: ProbeFixWords | null =
          ownSetting || isWorkRefused
            ? null
            : getProbeFixOnDeployment({
                helm: composeSetting ? null : probe.helm,
                work: work,
                installKind: facts.installKind,
              });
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
              : ownFix || deployedFix?.fix || installFix,
          values: {
            probe: probe.name,
            ...(hasTime
              ? {}
              : { time: InstallationHealthUtil.formatTime(probe.since) }),
            ...(sizedFix
              ? sizedFix.values
              : ownSetting
                ? { setting: ownSetting }
                : deployedFix?.values || {}),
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
   * Each global probe that stopped reporting while another still reports
   * (#12953, GlobalProbesDisconnected), the one stopped longest first, with
   * when it last reported and what it leaves of its monitors: something to
   * fix while a monitor of its is checked by no other probe, worth a look
   * otherwise. While none reports, the server setup checklist says so, as
   * it always did.
   */
  public static globalProbeDisconnectedFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.GlobalProbeDisconnected
      ];

    return GlobalProbesDisconnectedUtil.getStopped(
      facts.globalProbesDisconnected,
    ).map((probe: DisconnectedGlobalProbe): InstallationHealthFinding => {
      const unchecked: number = Math.max(0, probe.unchecked);
      const fewer: number =
        GlobalProbesDisconnectedUtil.getCheckedFromFewer(probe);
      const plurals: Record<string, InstallationHealthPlural> = {
        ...(unchecked > 0
          ? {
              unchecked: {
                count: unchecked,
                ...INSTALLATION_HEALTH_MONITORS_CHECKED_BY_NO_OTHER_PROBE,
              },
            }
          : {}),
        ...(fewer > 0
          ? {
              fewer: {
                count: fewer,
                ...INSTALLATION_HEALTH_MONITORS_CHECKED_FROM_FEWER_PROBES,
              },
            }
          : {}),
      };

      return InstallationHealthUtil.finding({
        id: `${InstallationHealthFindingId.GlobalProbeDisconnected}-${probe.id}`,
        level:
          unchecked > 0
            ? InstallationHealthLevel.Fix
            : InstallationHealthLevel.Warn,
        title: catalogue.title,
        words:
          unchecked > 0 && fewer > 0
            ? catalogue.words
            : unchecked > 0
              ? INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS.unchecked
              : fewer > 0
                ? INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS.fewer
                : INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS.unused,
        fix:
          unchecked > 0 || fewer > 0
            ? catalogue.fix
            : INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX,
        values: { probe: GlobalProbesDisconnectedUtil.getName(probe) },
        plurals: Object.keys(plurals).length > 0 ? plurals : undefined,
        // getStopped keeps only a probe whose last report reads.
        times: { time: probe.lastAlive },
        adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.globalProbes,
      });
    });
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
   * setting, as before. `installKind`: how the server was installed, for
   * the standalone quickstart's own words (#13059).
   */
  public static getDevicePollFix(
    capacity: ProbeDevicePollCapacity | undefined,
    setting: string | null = null,
    helm?: ProbeHelmDeploymentRunning | null | undefined,
    installKind?: ServerInstallKind | null | undefined,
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
    // In the words of how the probe is run: the chart's, Compose's copies, by hand (#12962).
    const deployedFix: ProbeFixWords | null = getDevicePollFixOnDeployment({
      helm: helm,
      setting: setting,
      copies: capacity.suggestedCopies,
      value: value,
      installKind: installKind,
    });

    if (deployedFix) {
      return { ...deployedFix, plurals: plurals };
    }

    if (capacity.suggestedCopies === 1) {
      return setting
        ? {
            fix: getInstallKindWords({
              installKind: installKind,
              both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePollsOneCopy,
              byInstallKind:
                INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.devicePollsOneCopy,
            }),
            values: { setting: setting, value: value },
            plurals: plurals,
          }
        : {
            fix: getInstallKindWords({
              installKind: installKind,
              both: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy,
              byInstallKind:
                INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON.oneCopy,
            }),
            values: { value: value },
            plurals: plurals,
          };
    }

    return {
      fix: getInstallKindWords({
        installKind: installKind,
        both: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies,
        byInstallKind: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON.copies,
      }),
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

  /*
   * Each global Runner that has not heartbeated for the alive window, in the
   * time OneUptime was receiving (#12963), the one silent longest first:
   * something to fix while no global Runner heartbeats, since a runbook step
   * that uses them waits and then fails; worth a look while another does.
   * One that never heartbeated is no outage: nobody started it yet.
   */
  public static globalRunnerFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const words: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.GlobalRunnerSilent];
    const isAnotherHeartbeating: boolean =
      GlobalRunnerHeartbeatsUtil.isAnyHeartbeating(facts.globalRunners);

    return GlobalRunnerHeartbeatsUtil.getSilent(facts.globalRunners).map(
      (runner: GlobalRunnerHeartbeat): InstallationHealthFinding => {
        return InstallationHealthUtil.finding({
          id: `${InstallationHealthFindingId.GlobalRunnerSilent}-${runner.id}`,
          level: isAnotherHeartbeating
            ? InstallationHealthLevel.Warn
            : InstallationHealthLevel.Fix,
          title: words.title,
          words: isAnotherHeartbeating
            ? INSTALLATION_HEALTH_GLOBAL_RUNNER_SILENT_WITH_OTHERS_WORDS
            : words.words,
          // The install's own: this install's steps only (#12793).
          fix: GlobalRunnerHeartbeatsUtil.isBundled(runner)
            ? getInstallKindWords({
                installKind: facts.installKind,
                both: INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
                byInstallKind: INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON,
              })
            : words.fix,
          values: { runner: GlobalRunnerHeartbeatsUtil.getName(runner) },
          // getSilent keeps only a Runner whose last heartbeat reads.
          times: { time: runner.lastAlive || "" },
          adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.globalRunners,
          guidePath: INSTALLATION_HEALTH_GUIDES.globalRunners,
        });
      },
    );
  }

  /*
   * A newer release (#12885, UpdateAvailableHealth): info when there is
   * nothing to read before taking it. A warning when the releases in
   * between list breaking changes - each one under the words - when a
   * security advisory affects this version, when a newer release has been
   * out for more than 30 days, or when what lies in between is not known.
   */
  public static versionFindings(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    if (!facts.version.isUpdateAvailable || !facts.version.latest) {
      return [];
    }

    // An upgrade to it that stopped says so, with its own fix (#12883).
    if (
      facts.upgrade &&
      UpgradeHealthUtil.reaches(facts.upgrade, facts.version.latest)
    ) {
      return [];
    }

    const update: InstallationHealthUpdate | null | undefined = facts.update;
    const reason: UpdateAvailableReason =
      UpdateAvailableHealthUtil.getReason(update);
    const catalogue: { title: string; words: string } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpdateAvailable];
    const changes: InstallationHealthPlural | null =
      update && update.breakingChangeCount > 0
        ? {
            count: update.breakingChangeCount,
            ...INSTALLATION_HEALTH_BREAKING_CHANGES,
          }
        : null;

    let words: string = catalogue.words;

    if (reason === UpdateAvailableReason.Routine) {
      words = INSTALLATION_HEALTH_UPDATE_WORDS.routine;
    } else if (reason === UpdateAvailableReason.BreakingChanges) {
      words = INSTALLATION_HEALTH_UPDATE_WORDS.breakingChanges;
    } else if (reason === UpdateAvailableReason.SecurityAdvisory) {
      words = changes
        ? INSTALLATION_HEALTH_UPDATE_WORDS.securityAdvisoryAndBreakingChanges
        : INSTALLATION_HEALTH_UPDATE_WORDS.securityAdvisory;
    } else if (reason === UpdateAvailableReason.Behind) {
      words = INSTALLATION_HEALTH_UPDATE_WORDS.behind;
    }

    return [
      InstallationHealthUtil.finding({
        id: InstallationHealthFindingId.UpdateAvailable,
        level:
          reason === UpdateAvailableReason.Routine
            ? InstallationHealthLevel.Info
            : InstallationHealthLevel.Warn,
        title: catalogue.title,
        words: words,
        fix: InstallationHealthUtil.getFix(
          InstallationHealthFindingId.UpdateAvailable,
          facts.installKind,
        ),
        values: {
          current: facts.version.current,
          latest: facts.version.latest,
        },
        plurals: changes ? { changes: changes } : undefined,
        times:
          reason === UpdateAvailableReason.Behind && update?.newerSince
            ? { time: update.newerSince }
            : undefined,
        details: UpdateAvailableHealthUtil.getDetails(update),
        guidePath: InstallationHealthUtil.getGuide(
          InstallationHealthFindingId.UpdateAvailable,
          facts.installKind,
        ),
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
      /*
       * Two-factor authentication required of every master admin (#13125):
       * said so, naming nobody, and only worth knowing, while some master
       * admin has yet to set it up - OneUptime asks them at their next
       * sign-in, and nobody has anything to do.
       */
      if (
        check.id === ServerSetupCheckId.MasterAdminTwoFactor &&
        check.isRequiredOfMasterAdmins
      ) {
        if (
          check.masterAdminsYetToSetUpCount &&
          check.masterAdminsYetToSetUpCount > 0
        ) {
          findings.push(
            InstallationHealthUtil.finding({
              id: InstallationHealthFindingId.MasterAdminWithoutTwoFactor,
              level: InstallationHealthLevel.Info,
              title:
                INSTALLATION_HEALTH_WORDS[
                  InstallationHealthFindingId.MasterAdminWithoutTwoFactor
                ].title,
              words: MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS.health,
              fix: MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS.healthFix,
              plurals: {
                admins: {
                  count: check.masterAdminsYetToSetUpCount,
                  ...INSTALLATION_HEALTH_MASTER_ADMINS,
                },
              },
              adminPath: SERVER_SETUP_ADMIN_PATHS.authentication,
            }),
          );
        }

        continue;
      }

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

      /*
       * HTTPS on, with a certificate browsers refuse: the TLS finding of
       * the certificate people get says so, and why (#12970).
       */
      if (
        check.id === ServerSetupCheckId.Https &&
        check.status === ServerSetupStatus.Failing
      ) {
        continue;
      }

      // Said problem by problem, in its own words (workspaceAppFindings).
      if (check.id === ServerSetupCheckId.SlackAndMicrosoftTeams) {
        continue;
      }

      /*
       * Outage notifications that reach nobody, in OneUptime Health's own
       * words (#12787). Not checked says nothing: the checklist's unread
       * facts are a finding of their own.
       */
      if (check.id === ServerSetupCheckId.OutageNotifications) {
        if (check.status === ServerSetupStatus.NotSetUp) {
          findings.push(
            InstallationHealthUtil.ofCatalogue({
              id: InstallationHealthFindingId.OutageNotificationsReachNobody,
              level: InstallationHealthLevel.Warn,
              adminPath: SERVER_SETUP_ADMIN_PATHS.email,
            }),
          );
        }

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

      // A channel that pages people, set up and now failing (#12942).
      if (InstallationHealthSetupReason.isPagingChannelFailing(check)) {
        level = InstallationHealthLevel.Fix;
      }

      /*
       * Backups that were set up, and failed or stopped (#12788): a restore
       * is needed on the day nobody expects. Never set up stays a warning,
       * and so do backups made on time that no restore check proved in 30
       * days (#12907): they neither failed nor stopped.
       */
      if (
        check.id === ServerSetupCheckId.Backups &&
        (check.status === ServerSetupStatus.Failing ||
          check.status === ServerSetupStatus.Stale) &&
        !check.isRestoreUnproven
      ) {
        level = InstallationHealthLevel.Fix;
      }

      // With what the provider said, when the check says it (#12942).
      const words: string =
        InstallationHealthSetupReason.getWords(check) ||
        ServerSetupChecklistUtil.getStatusWords(check);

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
    return {
      ...(check.time
        ? { time: InstallationHealthUtil.formatTime(check.time) }
        : {}),
      // What the provider said, and whom it was sent through (#12942).
      ...InstallationHealthSetupReason.getValues(check),
    };
  }

  // Every finding, worst first: what to fix, then what is worth a look.
  public static evaluate(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthFinding> {
    const findings: Array<InstallationHealthFinding> = [
      ...InstallationHealthUtil.datastoreFindings(facts),
      ...InstallationHealthUtil.uncheckedFindings(facts),
      ...InstallationHealthUtil.valkeyHealthFindings(facts),
      ...InstallationHealthUtil.postgresHealthFindings(facts),
      // PostgreSQL's disk, and a slot keeping WAL on it (#12766).
      ...InstallationHealthUtil.postgresDiskFindings(facts),
      ...InstallationHealthUtil.clickhouseHealthFindings(facts),
      ...InstallationHealthUtil.datastoreVersionFindings(facts),
      ...InstallationHealthUtil.migrationFindings(facts),
      ...InstallationHealthUtil.upgradeFindings(facts),
      ...InstallationHealthUtil.clickhouseSchemaFindings(facts),
      ...InstallationHealthUtil.startupMigrationFindings(facts),
      ...InstallationHealthUtil.databaseAheadFindings(facts),
      ...InstallationHealthUtil.queueWorkerFindings(facts),
      ...InstallationHealthUtil.scheduledJobFindings(facts),
      ...InstallationHealthUtil.ownCheckFindings(facts),
      ...InstallationHealthUtil.selfHeartbeatFindings(facts),
      ...InstallationHealthUtil.hostCheckFindings(facts),
      ...InstallationHealthUtil.processFindings(facts),
      ...InstallationHealthUtil.diskFindings(facts),
      ...InstallationHealthUtil.tlsCertificateFindings(facts),
      ...InstallationHealthUtil.servedCertificateFindings(facts),
      ...InstallationHealthUtil.enterpriseLicenseFindings(facts),
      ...InstallationHealthUtil.runtimeConfigFindings(facts),
      ...InstallationHealthUtil.addressFindings(facts),
      ...InstallationHealthUtil.realtimeConnectionFindings(facts),
      ...InstallationHealthUtil.liveUpdatesLongPollingFindings(facts),
      ...InstallationHealthUtil.networkFindings(facts),
      ...InstallationHealthUtil.setupFindings(facts),
      ...InstallationHealthUtil.extendedSendingChannelFindings(facts),
      ...InstallationHealthUtil.twilioCallbackFindings(facts),
      ...InstallationHealthUtil.customChannelFindings(facts),
      ...InstallationHealthUtil.notificationDeliveryFindings(facts),
      ...InstallationHealthUtil.workspaceAppFindings(facts),
      ...InstallationHealthUtil.queueFindings(facts),
      ...InstallationHealthUtil.queueJobFailureFindings(facts),
      ...InstallationHealthUtil.auditLogEntryFindings(facts),
      ...InstallationHealthUtil.receivingFindings(facts),
      ...InstallationHealthUtil.telemetryRefusedFindings(facts),
      ...InstallationHealthUtil.clockFindings(facts),
      ...InstallationHealthUtil.probeWorkFindings(facts),
      ...InstallationHealthUtil.probeFindings(facts),
      ...InstallationHealthUtil.globalProbeDisconnectedFindings(facts),
      ...InstallationHealthUtil.probeFleetFindings(facts),
      ...InstallationHealthUtil.globalRunnerFindings(facts),
      ...InstallationHealthUtil.globalProbeReleaseFindings(facts),
      ...InstallationHealthUtil.versionFindings(facts),
    ];

    return InstallationHealthUtil.worstFirst(findings);
  }

  // Fix before warn, and info last, keeping each level's order.
  public static worstFirst(
    findings: Array<InstallationHealthFinding>,
  ): Array<InstallationHealthFinding> {
    return [
      ...findings.filter((finding: InstallationHealthFinding): boolean => {
        return finding.level === InstallationHealthLevel.Fix;
      }),
      ...findings.filter((finding: InstallationHealthFinding): boolean => {
        return (
          finding.level !== InstallationHealthLevel.Fix &&
          finding.level !== InstallationHealthLevel.Info
        );
      }),
      ...findings.filter((finding: InstallationHealthFinding): boolean => {
        return finding.level === InstallationHealthLevel.Info;
      }),
    ];
  }

  // Whether a finding asks for something to be done: a fix or a warning, not info.
  public static needsAttention(finding: InstallationHealthFinding): boolean {
    return finding.level !== InstallationHealthLevel.Info;
  }

  /*
   * What was looked at. A check that could not run is left out rather than
   * read as all right (#12927): whether a server works the queues, where
   * Valkey would not say, and OneUptime's own checks, where their runs could
   * not be read. `npm run doctor` says the queues are moving only when the
   * first is listed. And every check that could not run, or not all of it
   * (#12759).
   */
  public static getChecked(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthCheck> {
    const unchecked: Array<InstallationHealthCheck> =
      InstallationHealthUtil.getUncheckedFacts(facts).map(
        (entry: InstallationHealthUncheckedFact): InstallationHealthCheck => {
          return entry.check;
        },
      );

    return Object.values(InstallationHealthCheck).filter(
      (check: InstallationHealthCheck): boolean => {
        if (unchecked.includes(check)) {
          return false;
        }

        switch (check) {
          case InstallationHealthCheck.QueueWorkers:
            return QueueWorkersHealthUtil.isChecked(facts.queues);
          case InstallationHealthCheck.ScheduledJobs:
            return Boolean(facts.scheduledJobs);
          case InstallationHealthCheck.QueueJobFailures:
            return QueueJobFailuresHealthUtil.isChecked(facts.queues);
          case InstallationHealthCheck.OwnChecks:
            return Boolean(facts.ownChecks);
          case InstallationHealthCheck.TwilioCallbacks:
            return TwilioCallbacksUtil.isChecked(facts.twilioCallbacks);
          // Left out when the global Runners could not be read (#12963).
          case InstallationHealthCheck.GlobalRunners:
            return Boolean(facts.globalRunners);
          /*
           * Left out when the counts were not read (#12948): null. One
           * that could not be read is said above as not run.
           */
          case InstallationHealthCheck.NotificationDelivery:
            return facts.notificationDelivery !== null;
          case InstallationHealthCheck.Processes:
            return Boolean(facts.processes);
          default:
            return true;
        }
      },
    );
  }

  // Each check once, the first said of it.
  private static oneEachCheck(
    entries: ReadonlyArray<InstallationHealthUncheckedFact>,
  ): Array<InstallationHealthUncheckedFact> {
    const kept: Array<InstallationHealthUncheckedFact> = [];

    for (const entry of entries) {
      if (
        !kept.some((other: InstallationHealthUncheckedFact): boolean => {
          return other.check === entry.check;
        })
      ) {
        kept.push(entry);
      }
    }

    return kept;
  }

  /*
   * The checks that could not run (#12759): those the server's reads say,
   * and whether a server works the queues where that could not be told -
   * for the queues' own reason when they were not read, or because Valkey
   * did not list its connections.
   */
  public static getUncheckedFacts(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthUncheckedFact> {
    const entries: Array<InstallationHealthUncheckedFact> =
      InstallationHealthUtil.oneEachCheck(facts.unchecked || []);
    const find: (
      check: InstallationHealthCheck,
    ) => InstallationHealthUncheckedFact | undefined = (
      check: InstallationHealthCheck,
    ): InstallationHealthUncheckedFact | undefined => {
      return entries.find((entry: InstallationHealthUncheckedFact): boolean => {
        return entry.check === check;
      });
    };

    if (
      !find(InstallationHealthCheck.QueueWorkers) &&
      !QueueWorkersHealthUtil.isChecked(facts.queues)
    ) {
      const queues: InstallationHealthUncheckedFact | undefined = find(
        InstallationHealthCheck.Queues,
      );

      if (queues) {
        entries.push({
          ...queues,
          check: InstallationHealthCheck.QueueWorkers,
        });
      } else if (facts.queues.length > 0) {
        entries.push({
          check: InstallationHealthCheck.QueueWorkers,
          reason: InstallationHealthUncheckedReason.ConnectionsUnlisted,
        });
      }
    }

    return entries;
  }

  // A check that could not run, as the answer says it: its name, and why.
  public static uncheckedOf(
    entry: InstallationHealthUncheckedFact,
  ): InstallationHealthUnchecked {
    const values: Record<string, string> = {};

    if (entry.reason === InstallationHealthUncheckedReason.Failed) {
      values["error"] = entry.error || "no reason was given";
    }

    if (entry.reason === InstallationHealthUncheckedReason.DatastoreDown) {
      values["datastore"] = entry.datastore
        ? INSTALLATION_HEALTH_CHECK_TITLES[entry.datastore]
        : "a datastore";
    }

    if (entry.reason === InstallationHealthUncheckedReason.ReplicasUnanswered) {
      values["replicas"] = (entry.replicas || []).join(", ") || "a replica";
    }

    const plurals: Record<string, InstallationHealthPlural> = {};

    if (entry.reason === InstallationHealthUncheckedReason.TimedOut) {
      plurals["seconds"] = {
        count: Math.max(0, Math.round(entry.seconds || 0)),
        ...INSTALLATION_HEALTH_SECONDS,
      };
    }

    return InstallationHealthUtil.unchecked({
      check: entry.check,
      title: INSTALLATION_HEALTH_CHECK_TITLES[entry.check],
      words: INSTALLATION_HEALTH_UNCHECKED_WORDS[entry.reason],
      values: values,
      plurals: Object.keys(plurals).length > 0 ? plurals : undefined,
    });
  }

  // A check that could not run, with its words filled for a terminal.
  private static unchecked(data: {
    check: InstallationHealthCheck;
    title: string;
    words: string;
    values: Record<string, string>;
    plurals?: Record<string, InstallationHealthPlural> | undefined;
  }): InstallationHealthUnchecked {
    const values: Record<string, string> = { ...data.values };

    for (const [key, plural] of Object.entries(data.plurals || {})) {
      values[key] = englishPlural(plural);
    }

    return {
      check: data.check,
      title: data.title,
      words: data.words,
      values: values,
      ...(data.plurals ? { plurals: data.plurals } : {}),
      sentence: fillTemplate(data.words, values),
    };
  }

  public static getUnchecked(
    facts: InstallationHealthFacts,
  ): Array<InstallationHealthUnchecked> {
    return InstallationHealthUtil.getUncheckedFacts(facts).map(
      (entry: InstallationHealthUncheckedFact): InstallationHealthUnchecked => {
        return InstallationHealthUtil.uncheckedOf(entry);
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
      unchecked: InstallationHealthUtil.getUnchecked(data.facts),
      version: data.facts.version,
      products: InstallationHealthUtil.getProducts(data.facts.serverProducts),
      // Only from a server that sends one: an answer without it is as before.
      ...(data.facts.selfHeartbeat
        ? { selfHeartbeat: data.facts.selfHeartbeat }
        : {}),
      // Only where a doctor reports (#12820): an answer without it is as before.
      ...(data.facts.hostChecks && data.facts.hostChecks.length > 0
        ? { hostChecks: HostChecksUtil.getLines(data.facts.hostChecks) }
        : {}),
      areScheduledBackupsOn: data.facts.areScheduledBackupsOn,
      addressProof: data.addressProof,
      checkedAt: data.checkedAt,
      installKind: data.facts.installKind || ServerInstallKind.Unknown,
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

      /*
       * Whole, up to the length the record of what needed attention keeps
       * an id at (InstallationHealthHistory's toStoredKey, #13110): an id
       * names a domain or a host the install chose, and one cut shorter
       * found no open period, or shared its start with another's.
       */
      const id: string | null = readText(
        row["id"],
        INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH,
      );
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
          details: InstallationHealthUtil.readDetails(row["details"]),
          adminPath: InstallationHealthUtil.readPath(row["adminPath"]),
          guidePath: InstallationHealthUtil.readPath(row["guidePath"]),
          links: InstallationHealthUtil.readLinks(row["links"]),
          action: parseInstallationHealthAction(row["action"]),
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
      // Only from a server that lists them (#12759): an answer without it is as before.
      ...(Array.isArray(value["unchecked"])
        ? {
            unchecked: InstallationHealthUtil.readUnchecked(
              value["unchecked"] as Array<unknown>,
            ),
          }
        : {}),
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
      ...(HostChecksUtil.readLines(value["hostChecks"]).length > 0
        ? { hostChecks: HostChecksUtil.readLines(value["hostChecks"]) }
        : {}),
      addressProof: readText(value["addressProof"], 200),
      checkedAt: readText(value["checkedAt"], 100) || "",
      installKind: readServerInstallKind(value["installKind"]),
    };
  }

  // The checks that could not run, read strictly: a check this reader knows, its name and why.
  private static readUnchecked(
    rows: Array<unknown>,
  ): Array<InstallationHealthUnchecked> {
    const unchecked: Array<InstallationHealthUnchecked> = [];

    for (const row of rows) {
      if (!isObject(row)) {
        continue;
      }

      const check: InstallationHealthCheck | null = Object.values(
        InstallationHealthCheck,
      ).includes(row["check"] as InstallationHealthCheck)
        ? (row["check"] as InstallationHealthCheck)
        : null;
      const title: string | null = readText(row["title"], 200);
      const words: string | null = readText(row["words"]);

      if (!check || !title || !words) {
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

      unchecked.push(
        InstallationHealthUtil.unchecked({
          check: check,
          title: title,
          words: words,
          values: values,
          plurals: InstallationHealthUtil.readPlurals(row["plurals"]),
        }),
      );
    }

    return unchecked;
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

  // A finding's lines under its words, read strictly: text, and not many.
  private static readDetails(value: unknown): Array<string> | undefined {
    if (!Array.isArray(value)) {
      return undefined;
    }

    const details: Array<string> = [];

    for (const entry of value.slice(0, MAX_FINDING_DETAILS)) {
      const line: string | null = readText(entry, MAX_FINDING_DETAIL_LENGTH);

      if (line) {
        details.push(line);
      }
    }

    return details.length > 0 ? details : undefined;
  }

  // A finding's own links, each to a path on this server.
  private static readLinks(
    value: unknown,
  ): Array<InstallationHealthLink> | undefined {
    if (!Array.isArray(value)) {
      return undefined;
    }

    const links: Array<InstallationHealthLink> = [];

    for (const entry of value as Array<unknown>) {
      if (!isObject(entry)) {
        continue;
      }

      const text: string | null = readText(entry["text"], 300);
      const adminPath: string | null = InstallationHealthUtil.readPath(
        entry["adminPath"],
      );

      if (text && adminPath) {
        links.push({ text: text, adminPath: adminPath });
      }
    }

    return links.length > 0 ? links : undefined;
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
