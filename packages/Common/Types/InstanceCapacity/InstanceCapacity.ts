import { formatReaderFigure, writeFigureInLanguage } from "../DateLanguage";
import OneUptimeDate from "../Date";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_BEHIND_BY,
  InstallationHealthPluralWords,
} from "../InstallationHealth/InstallationHealth";
import { JSONObject } from "../JSON";
import ProbeBehindUtil, { ProbeBehindBy } from "../Probe/ProbeBehind";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { readServerInstallKind } from "../InstallationHealth/InstallKindWords";
import { translationKey, Translator } from "../Translator";
import {
  CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS,
  CLICKHOUSE_DISK_FORECAST_HEALTHY_FROM_DAYS,
  CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS,
  InstanceCapacityForecast,
  InstanceCapacityForecastBasis,
  InstanceCapacityTrendPoint,
  POSTGRES_CONNECTIONS_SCOPE,
  POSTGRES_DISK_SCOPE,
  getClickhouseDiskScope,
  getInstanceCapacityForecastDays,
  parseInstanceCapacityForecast,
  parseInstanceCapacityTrend,
} from "./InstanceCapacityForecast";
import {
  QUEUE_JOBS_SETTINGS,
  QUEUE_WAIT_DEFAULT_LIMIT,
  QUEUE_WAIT_SECONDS,
  QueueJobsRunBy,
  QueueJobsSetting,
  QueueWaitLimit,
  getQueueJobsRunByOf,
  getQueueJobsSetting,
  getQueueWaitLimit,
  getQueueWaitShareOfLimit,
  isQueueWaitNearLimit,
  readQueueJobsRunByValue,
} from "./QueueWait";
import {
  POSTGRES_CONNECTIONS_FIX_PERCENT,
  POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT,
  POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
  QUEUE_WAIT_FIX_AFTER_MS,
  VALKEY_MEMORY_FIX_PERCENT,
  VALKEY_MEMORY_HEALTHY_BELOW_PERCENT,
  VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
  isValkeyMemoryAtFixLine,
} from "../InstanceHealth/HealthThresholds";
import {
  POSTGRES_DISK_FIX_PERCENT,
  POSTGRES_DISK_WARN_PERCENT,
  POSTGRES_VOLUME_SETTINGS,
  PostgresVolumeSource,
} from "../InstallationHealth/PostgresDisk";
import {
  InstanceCapacityPgBouncerReading,
  isPgBouncerNearLimit,
  PGBOUNCER_WAIT_CRITICAL_MS,
  PGBOUNCER_WAIT_NEAR_LIMIT_MS,
} from "./PgBouncerPools";

/*
 * WHAT THIS SERVER IS ABOUT TO RUN OUT OF, AND THE ONE SETTING THAT GIVES
 * IT MORE ROOM.
 *
 * OneUptime is a monitoring product, so it should be the first to know it
 * is running out of room. Six limits are checked, on every edition:
 *
 *   - Valkey memory: used_memory against maxmemory. Ingest refuses bulk
 *     telemetry at TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT (85%) of it
 *     (TelemetryIngestShedding), so this says so well before. A Valkey with
 *     no maxmemory is a finding of its own: it grows until its node runs out
 *     of memory, and the kernel's kill empties it.
 *   - Background jobs: how long the oldest job has waited in the queues the
 *     workers drain (INSTANCE_CAPACITY_QUEUES). A queue whose oldest job
 *     waits minutes is a queue the workers no longer keep up with. Each
 *     queue has its own limit (QueueWait, #12931): paging, the probes'
 *     results and the rest of the critical workers' queues cannot wait as
 *     long as bulk telemetry.
 *   - PostgreSQL connections: every role's backends against what
 *     OneUptime's role can open - max_connections less the slots reserved
 *     for superusers (#12770) - past which PostgreSQL refuses every new
 *     connection. Behind PgBouncer (#12913, PgBouncerPools), PgBouncer's
 *     pool instead: PostgreSQL's own count stops where the pool holds it,
 *     while clients wait in PgBouncer for a connection.
 *   - PostgreSQL's disk (#12766): what its databases and WAL take of its
 *     volume, where the install tells its size (POSTGRES_VOLUME_SIZE_BYTES).
 *     When it fills, PostgreSQL refuses every write. Where the size is not
 *     told - a stock Docker Compose install, whose disk ClickHouse's check
 *     watches - there is nothing to measure.
 *   - ClickHouse's disk (#12783): the fullest writable local disk of any
 *     shard or replica. When one fills, ClickHouse stops saving telemetry.
 *     Its line is the ClickHouse page's notification threshold, and its
 *     emails have a switch there (Notify on high capacity), on unless a
 *     master admin turns it off. A disk forecast to fill within two weeks
 *     is near its limit too, however full it is now (#12799,
 *     InstanceCapacityForecast).
 *   - Global probes: the share of a connected global probe's monitors whose
 *     check is more than five minutes past due.
 *
 * Each is near its limit from one value and healthy again only below a
 * lower one, so a value that hovers around the line is told of once
 * (hysteresis): `nearLimitBefore` says whether a check was near its limit
 * at its last evaluation (its InstanceHealthLog notification is open). A
 * check that cannot read its datastore is Unknown: never a false alarm,
 * and never a reason to say all is well.
 *
 * Three readers use the same rules and words:
 *
 *   - the Workers' InstanceHealth:EvaluateInstanceCapacity job, every five
 *     minutes, which emails the master admins (InstanceHealthNotification)
 *     when one gets near its limit and records it in the instance log;
 *   - GET /api/admin/health/capacity, which evaluates them live;
 *   - OneUptime Health > Capacity in the Admin Dashboard, which draws the
 *     answer in the reader's language (getWords with the page's
 *     translator; the job hands it an English one).
 *
 * Pure, with no Node or browser APIs.
 */

export enum InstanceCapacityCheck {
  ValkeyMemory = "valkey-memory",
  QueueBacklog = "queue-backlog",
  PostgresConnections = "postgres-connections",
  // PostgreSQL's volume (#12766).
  PostgresDisk = "postgres-disk",
  ClickhouseDisk = "clickhouse-disk",
  ProbeBacklog = "probe-backlog",
}

// The checks, in the order the page lists them.
export const INSTANCE_CAPACITY_CHECKS: ReadonlyArray<InstanceCapacityCheck> = [
  InstanceCapacityCheck.ValkeyMemory,
  InstanceCapacityCheck.QueueBacklog,
  InstanceCapacityCheck.PostgresConnections,
  InstanceCapacityCheck.PostgresDisk,
  InstanceCapacityCheck.ClickhouseDisk,
  InstanceCapacityCheck.ProbeBacklog,
];

export enum InstanceCapacityState {
  Healthy = "healthy",
  NearLimit = "near-limit",
  // Its datastore could not be read: nothing is said either way.
  Unknown = "unknown",
}

// The setting that gives a check more room.
export enum InstanceCapacitySetting {
  ValkeyMemory = "valkey-memory",
  Workers = "workers",
  TelemetryWriters = "telemetry-writers",
  PgBouncer = "pgbouncer",
  // Behind PgBouncer (#12913): its pool's size, with PostgreSQL's max_connections.
  PgBouncerPools = "pgbouncer-pools",
  /*
   * PostgreSQL's disk (#12766), by where its volume is: the chart's own
   * PostgreSQL, CloudNativePG's, or a disk an operator sized.
   */
  PostgresDiskChart = "postgres-disk-chart",
  PostgresDiskCnpg = "postgres-disk-cnpg",
  PostgresDiskExternal = "postgres-disk-external",
  /*
   * ClickHouse's disk, by how the server was installed (ServerInstallKind):
   * the Helm chart's volume, the Docker Compose server's disk, or both,
   * each named, where it cannot tell.
   */
  ClickhouseDiskKubernetes = "clickhouse-disk-kubernetes",
  ClickhouseDiskDockerCompose = "clickhouse-disk-docker-compose",
  ClickhouseDisk = "clickhouse-disk",
  ProbeCapacity = "probe-capacity",
}

// A Valkey this server uses: its own, and the one its queues use when apart.
export enum InstanceCapacityValkey {
  Valkey = "valkey",
  QueueValkey = "queue-valkey",
}

/*
 * Valkey memory: near the limit at 70% of maxmemory, healthy again below
 * 60%. Ingest refuses bulk telemetry at 85% (TelemetryIngestShedding's
 * DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT), so 70% leaves room to act.
 * OneUptime Health's one rule (HealthThresholds, #12768): its card and its
 * alerts read the same lines.
 */
export {
  VALKEY_MEMORY_HEALTHY_BELOW_PERCENT,
  VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
};

/*
 * The Helm chart derives Valkey's maxmemory from its memory limit
 * (valkey.maxmemoryPercentOfMemoryLimit): 75% of it, or 60% with
 * persistence, leaving the rest for what maxmemory does not count.
 */
export const VALKEY_MAXMEMORY_SHARE_OF_LIMIT_PERCENT: number = 75;
export const VALKEY_MAXMEMORY_SHARE_WITH_PERSISTENCE_PERCENT: number = 60;

/*
 * Background jobs: near the limit once the oldest waiting job has waited
 * ten minutes, healthy again once it waits less than two. The default:
 * paging, the probes' results, the telemetry monitors' evaluations, new
 * records' follow-ups and subscriber fan-outs have limits of their own
 * (QUEUE_WAIT_LIMITS, #12931, #13072).
 */
export const QUEUE_BACKLOG_NEAR_LIMIT_MS: number =
  QUEUE_WAIT_DEFAULT_LIMIT.nearLimitMs;
export const QUEUE_BACKLOG_HEALTHY_BELOW_MS: number =
  QUEUE_WAIT_DEFAULT_LIMIT.healthyBelowMs;

// What the queue check says when no job has waited a minute yet.
const QUEUE_WAIT_WORTH_SAYING_MS: number = 60 * 1000;

/*
 * The queues the workers drain whose oldest job is read: bulk telemetry,
 * the probes' and incoming requests' results, the three the Worker queue
 * split into (#11749) - crons and notifications, life-critical crons
 * (on-call paging) and subscriber fan-outs - and the other two the
 * critical workers take (#13072): the telemetry monitors' evaluations, and
 * a new incident's or alert's follow-up. Each is a QueueName value (the
 * server's Queue holds them to it), so this pure module can name them.
 */
export const INSTANCE_CAPACITY_TELEMETRY_QUEUE: string = "Telemetry";

export const INSTANCE_CAPACITY_QUEUES: ReadonlyArray<string> = [
  INSTANCE_CAPACITY_TELEMETRY_QUEUE,
  "MonitorIngest",
  "Worker",
  "WorkerCritical",
  "WorkerNotifications",
  "TelemetryMonitorEvaluation",
  "RecordCreatedFollowUp",
];

/*
 * PostgreSQL connections: near the limit at 80% of what OneUptime's role
 * can open (max_connections less the reserved slots), healthy again below
 * 70%. OneUptime Health's one rule (HealthThresholds, #12768).
 */
export {
  POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT,
  POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
};

/*
 * PostgreSQL's disk (#12766): near the limit at 80% of its volume, where
 * OneUptime Health calls it worth a look, healthy again below 75%; critical
 * from 90%, where Health calls it something to fix: the master admins are
 * emailed again.
 */
export const POSTGRES_DISK_NEAR_LIMIT_PERCENT: number =
  POSTGRES_DISK_WARN_PERCENT;
export const POSTGRES_DISK_HEALTHY_BELOW_PERCENT: number = 75;
export const POSTGRES_DISK_CRITICAL_PERCENT: number = POSTGRES_DISK_FIX_PERCENT;

/*
 * ClickHouse's disk (#12783): near the limit from the notification
 * threshold set on the ClickHouse page of OneUptime Health - 80% used
 * unless a master admin changed it - and healthy again five points below
 * it. Critical from 90%, or the threshold when it is higher: the master
 * admins are emailed once more, and get a Master Admin Alert by push and
 * SMS (ServerAlerts). ClickHouse stops saving telemetry once a disk is
 * full, and its merges need room of their own before that.
 */
export const CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT: number = 80;
export const CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT: number = 5;
export const CLICKHOUSE_DISK_CRITICAL_PERCENT: number = 90;

/*
 * Global probes: a monitor is late once its check is more than five
 * minutes past due. A probe is near the limit once at least 10% of its
 * monitors are late, and at least ten of them (a probe with a handful of
 * monitors is not behind because one was late), and healthy again below
 * 2%.
 */
export const PROBE_MONITOR_LATE_AFTER_MS: number = 5 * 60 * 1000;
export const PROBE_BACKLOG_NEAR_LIMIT_PERCENT: number = 10;
export const PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS: number = 10;
export const PROBE_BACKLOG_HEALTHY_BELOW_PERCENT: number = 2;

/*
 * Critical, in the email's badge, where OneUptime Health calls each
 * something to fix (HealthThresholds, #12768): Valkey from 85% of its
 * maxmemory, where ingest refuses telemetry - or from that line, when it
 * is set lower; PostgreSQL at the share the server alerts call a fix; a
 * queue whose oldest job has waited an hour.
 */
export const POSTGRES_CONNECTIONS_CRITICAL_PERCENT: number =
  POSTGRES_CONNECTIONS_FIX_PERCENT;
export const VALKEY_MEMORY_CRITICAL_PERCENT: number = VALKEY_MEMORY_FIX_PERCENT;
export const QUEUE_BACKLOG_CRITICAL_MS: number = QUEUE_WAIT_FIX_AFTER_MS;

// What one Valkey said of its memory.
export interface InstanceCapacityValkeyReading {
  instance: InstanceCapacityValkey;
  // Null: this Valkey could not be read.
  usedBytes: number | null;
  // Its maxmemory: 0 when it has none. Null: it could not be read.
  maxBytes: number | null;
}

// How long one queue's oldest waiting job has waited.
export interface InstanceCapacityQueueReading {
  queue: string;
  // 0 when no job waits. Null: the queue could not be read.
  oldestWaitingMs: number | null;
}

/*
 * PostgreSQL's connections in use, against what OneUptime's role can open:
 * max_connections less the slots reserved for superusers (#12770).
 */
export interface InstanceCapacityPostgresReading {
  inUse: number;
  max: number;
}

/*
 * PostgreSQL's volume, and what its databases and WAL take of it (#12766).
 * A null totalBytes: the install does not tell the size of the volume, so
 * there is nothing to measure.
 */
export interface InstanceCapacityPostgresDiskReading {
  totalBytes: number | null;
  // Null: its databases could not be read.
  usedBytes: number | null;
  // Where the volume is, which names the setting that grows it.
  source?: PostgresVolumeSource | undefined;
}

// One writable local ClickHouse disk, on one shard's replica.
export interface InstanceCapacityClickhouseDiskReading {
  host: string;
  diskName: string;
  usedBytes: number;
  totalBytes: number;
  /*
   * When it fills (#12799, InstanceCapacityForecast): within two weeks it
   * is near its limit however full it is now. Left out where it was not
   * read: the disk is judged by how full it is alone.
   */
  forecast?: InstanceCapacityForecast | undefined;
}

// What the ClickHouse page of OneUptime Health sets for its disk.
export interface InstanceCapacityClickhouseDiskSettings {
  // Its emails and Master Admin Alerts go out (Notify on high capacity).
  isNotificationOn: boolean;
  // The share used it is near its limit from (Notification threshold).
  nearLimitPercent: number;
}

// One connected global probe's monitors, and how many of them are late.
export interface InstanceCapacityProbeReading {
  probeId: string;
  probeName: string;
  monitors: number;
  late: number;
}

// What the server read, each part null where it could not be read.
export interface InstanceCapacityFacts {
  // One a Valkey; empty when none could be read.
  valkey: Array<InstanceCapacityValkeyReading>;
  // One a queue; empty when the queues could not be read.
  queues: Array<InstanceCapacityQueueReading>;
  postgres: InstanceCapacityPostgresReading | null;
  /*
   * PgBouncer's pools, where OneUptime reaches PostgreSQL through it
   * (#12913): PostgreSQL connections is judged by them. Null: PgBouncer
   * could not be read. Left out where PostgreSQL is reached directly.
   */
  pgbouncer?: InstanceCapacityPgBouncerReading | null | undefined;
  /*
   * PostgreSQL's disk (#12766). Null: it could not be read. Left out by a
   * reader that does not ask: the check is Unknown.
   */
  postgresDisk?: InstanceCapacityPostgresDiskReading | null | undefined;
  /*
   * ClickHouse's writable local disks, every shard's and replica's. Null:
   * they could not be read. Left out by a reader that does not ask: the
   * check is Unknown.
   */
  clickhouseDisks?:
    | Array<InstanceCapacityClickhouseDiskReading>
    | null
    | undefined;
  // The ClickHouse page's settings for its disk; left out: the defaults.
  clickhouseDiskSettings?: InstanceCapacityClickhouseDiskSettings | undefined;
  // The connected global probes. Null: they could not be read.
  probes: Array<InstanceCapacityProbeReading> | null;
  // Whether the server has a global probe at all, connected or not; null: unknown.
  hasGlobalProbes: boolean | null;
  // Whether the telemetry writers turned inserts away in the last minutes.
  isTelemetryWriterShedding: boolean;
  /*
   * The share of Valkey's maxmemory at which ingest refuses bulk telemetry
   * (TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT); 0 when it never does.
   */
  valkeyRefusePercent: number;
  /*
   * How the server was installed (getServerInstallKind), which each
   * result's setting is worded for (#12793). Left out: both installs.
   */
  installKind?: ServerInstallKind | undefined;
  /*
   * Who runs the background jobs, the app or workers apart from it
   * (readQueueJobsRunBy, #12931), which the Workers setting is worded for -
   * in this install's words when known, or in both installs' words otherwise
   * (#13030). Left out: generic workers advice.
   */
  queueJobsRunBy?: QueueJobsRunBy | undefined;
  /*
   * The critical queues the install leaves to critical workers of their
   * own (WORKER_QUEUES=-critical, #12914): the Workers setting of a queue
   * among them is the critical workers'. Left out: none.
   */
  criticalWorkerQueues?: Array<string> | undefined;
}

// Whether each check was near its limit when it was last evaluated.
export type InstanceCapacityNearLimitBefore = Partial<
  Record<InstanceCapacityCheck, boolean>
>;

// The Valkey a result describes: the one nearest its limit.
export interface InstanceCapacityValkeyDetail {
  instance: InstanceCapacityValkey;
  usedBytes: number;
  // 0: no maxmemory.
  maxBytes: number;
  // Null when it has no maxmemory.
  percent: number | null;
}

// The queue a result describes: the one whose oldest job waited longest.
export interface InstanceCapacityQueueDetail {
  queue: string;
  oldestWaitingMs: number;
}

export interface InstanceCapacityPostgresDetail {
  inUse: number;
  max: number;
  percent: number;
}

// What PostgreSQL's databases and WAL take of its volume (#12766).
export interface InstanceCapacityPostgresDiskDetail {
  usedBytes: number;
  totalBytes: number;
  percent: number;
}

/*
 * The ClickHouse disk a result describes: the one nearest its limit - the
 * fullest, unless another fills sooner - with when it fills, where known.
 */
export interface InstanceCapacityClickhouseDiskDetail {
  host: string;
  diskName: string;
  usedBytes: number;
  totalBytes: number;
  percent: number;
  forecast?: InstanceCapacityForecast | undefined;
}

// The global probe a result describes: the one furthest behind.
export interface InstanceCapacityProbeDetail {
  probeId: string;
  probeName: string;
  monitors: number;
  late: number;
  percent: number;
}

// One check's outcome.
export interface InstanceCapacityResult {
  check: InstanceCapacityCheck;
  state: InstanceCapacityState;
  /*
   * Unknown only: nothing is left to measure (a server with no global
   * probe at all, or without a Valkey), so an open notification resolves
   * instead of being held.
   */
  isNotApplicable?: boolean | undefined;
  // What the words describe; none when the check could not read anything.
  valkey?: InstanceCapacityValkeyDetail | undefined;
  queue?: InstanceCapacityQueueDetail | undefined;
  postgres?: InstanceCapacityPostgresDetail | undefined;
  // Behind PgBouncer (#12913): its pools, in place of PostgreSQL's count.
  pgbouncer?: InstanceCapacityPgBouncerReading | undefined;
  postgresDisk?: InstanceCapacityPostgresDiskDetail | undefined;
  clickhouseDisk?: InstanceCapacityClickhouseDiskDetail | undefined;
  probe?: InstanceCapacityProbeDetail | undefined;
  // Global probes only: how many connected global probes were read.
  connectedProbes?: number | undefined;
  // The setting that gives it more room.
  setting: InstanceCapacitySetting;
  /*
   * Valkey only: the share of maxmemory at which ingest refuses bulk
   * telemetry on the Valkey named. 0: never - shedding is off, or ingest
   * does not measure that Valkey, or it has no maxmemory.
   */
  refusePercent?: number | undefined;
  /*
   * ClickHouse's disk only: the share used it is near its limit from, as
   * the ClickHouse page sets it. Healthy again and critical are worked out
   * from it (getHealthyBelowPercent, getCriticalPercent).
   */
  nearLimitPercent?: number | undefined;
  /*
   * When what the result describes reaches its limit, and its last 30 days
   * (#12799, InstanceCapacityForecast): GET /api/admin/health/capacity
   * adds them from the hourly samples; ClickHouse's disk carries its
   * forecast from the check itself. Left out where they were not read.
   */
  forecast?: InstanceCapacityForecast | undefined;
  trend?: Array<InstanceCapacityTrendPoint> | undefined;
  /*
   * The install its setting is worded for (#12793): Docker Compose's
   * config.env, or the Helm chart's values. Left out, or Unknown, the
   * setting names both, as it did before.
   */
  installKind?: ServerInstallKind | undefined;
  /*
   * The Workers setting only: who runs the background jobs (#12931), so
   * it names the app's setting or the workers' - the critical workers',
   * for a queue the install leaves to them (#12914) - in this install's
   * words when known, or in both installs' words otherwise (#13030). Left
   * out: generic workers advice.
   */
  queueJobsRunBy?: QueueJobsRunBy | undefined;
}

// The answer of GET /api/admin/health/capacity.
export interface InstanceCapacityAnswer {
  results: Array<InstanceCapacityResult>;
  checkedAt: string;
}

/*
 * A setting's sentence: the values in {{placeholders}} are figures, the
 * slots the setting's name as it is typed (drawn as code).
 */
export interface InstanceCapacitySettingWords {
  template: string;
  values: Record<string, string>;
  slots: Record<string, string>;
}

// What a check says, in the words of the translator it was handed.
export interface InstanceCapacityWords {
  // The check's name and its state's, in English: the keys a page looks up.
  title: string;
  state: string;
  // What was measured, and where its limit is: whole sentences.
  measure: string;
  limits: Array<string>;
  setting: InstanceCapacitySettingWords;
  // When it reaches its limit, a sentence; null when no forecast was read.
  forecast: string | null;
}

// Each check's name: the words the doctor already names these things by.
export const INSTANCE_CAPACITY_TITLES: Readonly<
  Record<InstanceCapacityCheck, string>
> = {
  [InstanceCapacityCheck.ValkeyMemory]: translationKey("Valkey memory"),
  [InstanceCapacityCheck.QueueBacklog]: translationKey("Background jobs"),
  [InstanceCapacityCheck.PostgresConnections]: translationKey(
    "PostgreSQL connections",
  ),
  [InstanceCapacityCheck.PostgresDisk]: translationKey("PostgreSQL disk"),
  [InstanceCapacityCheck.ClickhouseDisk]: translationKey("ClickHouse disk"),
  [InstanceCapacityCheck.ProbeBacklog]: translationKey("Global probes"),
};

export const INSTANCE_CAPACITY_STATES: Readonly<
  Record<InstanceCapacityState, string>
> = {
  [InstanceCapacityState.Healthy]: translationKey("Healthy"),
  [InstanceCapacityState.NearLimit]: translationKey("Near the limit"),
  [InstanceCapacityState.Unknown]: translationKey("Unknown"),
};

// The Valkeys by the names the doctor gives them.
const INSTANCE_CAPACITY_VALKEY_NAMES: Readonly<
  Record<InstanceCapacityValkey, string>
> = {
  [InstanceCapacityValkey.Valkey]: translationKey("Valkey"),
  [InstanceCapacityValkey.QueueValkey]: translationKey("Queue Valkey"),
};

// What was measured.
export const INSTANCE_CAPACITY_MEASURES: {
  valkeyUsage: string;
  valkeyNoLimit: string;
  valkeyNotUsed: string;
  queueWaited: string;
  queueNoneWaiting: string;
  postgresUsage: string;
  pgbouncerWaiting: string;
  pgbouncerWaitingBriefly: string;
  pgbouncerNoneWaiting: string;
  pgbouncerPool: string;
  postgresDiskUsage: string;
  postgresDiskSizeNotTold: string;
  clickhouseDiskUsage: string;
  probeLate: string;
  probeNoneConnected: string;
  probeNoMonitors: string;
  unknown: string;
} = {
  valkeyUsage: translationKey(
    "{{instance}} uses {{percent}} of its {{max}} memory limit.",
  ),
  valkeyNoLimit: translationKey(
    "{{instance}} has no memory limit: it uses {{used}}, and can grow until the server it runs on runs out of memory.",
  ),
  valkeyNotUsed: translationKey("This OneUptime runs without Valkey."),
  queueWaited: translationKey(
    "The oldest job in the {{queue}} queue has waited {{waited}}.",
  ),
  queueNoneWaiting: translationKey(
    "No job has been waiting for a minute or more.",
  ),
  postgresUsage: translationKey(
    "PostgreSQL has {{percent}} of its connections in use: {{inUse}} of {{max}}.",
  ),
  // Behind PgBouncer (#12913): the clients waiting in its pool, and what it holds.
  pgbouncerWaiting: translationKey(
    "Clients wait in PgBouncer for a connection to PostgreSQL, the longest for {{waited}}.",
  ),
  pgbouncerWaitingBriefly: translationKey(
    "Clients wait in PgBouncer for a connection to PostgreSQL, none of them yet for a second.",
  ),
  pgbouncerNoneWaiting: translationKey(
    "No client waits in PgBouncer for a connection to PostgreSQL.",
  ),
  pgbouncerPool: translationKey(
    "Its pool holds {{inUse}} of the {{poolSize}} connections it may open.",
  ),
  postgresDiskUsage: translationKey(
    "PostgreSQL's volume is {{percent}} full: {{used}} of {{total}} used, by its databases and WAL.",
  ),
  postgresDiskSizeNotTold: translationKey(
    "This install does not tell the size of PostgreSQL's volume.",
  ),
  clickhouseDiskUsage: translationKey(
    "ClickHouse's disk {{disk}} on {{host}} is {{percent}} full: {{used}} of {{total}} used.",
  ),
  probeLate: translationKey(
    "{{probe}} is more than {{late}} late on {{percent}} of its monitors: {{lateMonitors}} of {{monitors}}.",
  ),
  probeNoneConnected: translationKey("No global probe is connected."),
  probeNoMonitors: translationKey(
    "No global probe has a monitor to check yet.",
  ),
  unknown: translationKey("This could not be measured just now."),
};

// Where each limit is.
export const INSTANCE_CAPACITY_LIMITS: {
  nearLimit: string;
  probeNearLimit: string;
  valkeyRefuses: string;
  valkeyCritical: string;
  queueCritical: string;
  postgresConnectionsCritical: string;
  pgbouncerNearLimit: string;
  pgbouncerCritical: string;
  postgresDiskCritical: string;
  clickhouseDiskCritical: string;
  clickhouseDiskForecast: string;
} = {
  nearLimit: translationKey(
    "Near the limit from {{nearLimit}}, healthy again below {{healthyBelow}}.",
  ),
  probeNearLimit: translationKey(
    "Near the limit once a probe is late on {{nearLimit}} of its monitors and on at least {{minimum}}, healthy again below {{healthyBelow}}.",
  ),
  valkeyRefuses: translationKey(
    "Bulk telemetry is refused from {{refusePercent}}.",
  ),
  /*
   * Where OneUptime Health calls each something to fix (#12768): the email
   * turns critical, and Valkey's memory and PostgreSQL's connections are a
   * Master Admin Alert there too (ServerAlerts).
   */
  valkeyCritical: translationKey(
    "Critical from {{critical}}: master admins are emailed again, and an outage notification goes out through any other channel set up under Outage Notifications.",
  ),
  queueCritical: translationKey(
    "Critical once its oldest job has waited {{critical}}: master admins are emailed again.",
  ),
  postgresConnectionsCritical: translationKey(
    "Critical from {{critical}}: master admins are emailed again, and an outage notification goes out through any other channel set up under Outage Notifications.",
  ),
  // Behind PgBouncer (#12913): how long a client waits in its pool.
  pgbouncerNearLimit: translationKey(
    "Near the limit once a client has waited {{nearLimit}} in PgBouncer, or clients wait at two reads a second apart; healthy again once none waits.",
  ),
  pgbouncerCritical: translationKey(
    "Critical once one has waited {{critical}}: master admins are emailed again.",
  ),
  postgresDiskCritical: translationKey(
    "Critical from {{critical}}: master admins are emailed again.",
  ),
  clickhouseDiskCritical: translationKey(
    "Critical from {{critical}}: master admins are emailed again, and an outage notification goes out through any other channel set up under Outage Notifications.",
  ),
  // When it fills counts too (#12799): the email goes out days ahead.
  clickhouseDiskForecast: translationKey(
    "Near the limit too once it is forecast to fill within {{nearDays}}; within {{criticalDays}}, master admins are emailed again.",
  ),
};

/*
 * When a limit runs out (#12799, InstanceCapacityForecast), a sentence:
 * at the growth of its last two weeks, or for ClickHouse's disks at what a
 * day of telemetry takes and how long it stays.
 */
export const INSTANCE_CAPACITY_FORECASTS: {
  days: string;
  diskDays: string;
  lessThanADay: string;
  full: string;
  diskFull: string;
  telemetrySettles: string;
  telemetryNotGrowing: string;
  notGrowing: string;
  notEnoughHistory: string;
} = {
  days: translationKey(
    "At its growth of the last two weeks, it reaches its limit in about {{days}}, around {{date}}.",
  ),
  diskDays: translationKey(
    "At {{rate}} a day, it fills in about {{days}}, around {{date}}.",
  ),
  lessThanADay: translationKey("less than a day"),
  full: translationKey("It is at its limit."),
  diskFull: translationKey("It is full."),
  /*
   * A ClickHouse disk on which retention deletes as much telemetry as comes
   * in, or will before it fills. PostgreSQL, images and backups are on the
   * same disk on Docker Compose, and no partition tells of them (#13066).
   */
  telemetrySettles: translationKey(
    "Telemetry stops growing at its retention. The disk then holds about {{settles}} of {{total}}, if nothing else on it grows.",
  ),
  telemetryNotGrowing: translationKey("Telemetry on this disk is not growing."),
  notGrowing: translationKey("It is not growing."),
  notEnoughHistory: translationKey(
    "There is not enough history yet to say when it reaches its limit.",
  ),
};

// A setting's sentence, and the names it puts in its slots.
export interface InstanceCapacitySettingSentence {
  template: string;
  slots: Record<string, string>;
}

/*
 * The installs each setting has a sentence of its own for: Docker Compose
 * and Kubernetes (#12793), and the standalone quickstart
 * (compose.quickstart.yml, #13405), whose settings are in the .env beside
 * it and which has no config.env, npm script or Helm value.
 */
export type InstanceCapacitySettingInstall =
  | ServerInstallKind.DockerCompose
  | ServerInstallKind.Kubernetes
  | ServerInstallKind.DockerComposeQuickstart;

// ClickHouse's disk where Docker Compose runs it, the quickstart's too.
const CLICKHOUSE_DISK_ON_DOCKER_COMPOSE: InstanceCapacitySettingSentence = {
  template: translationKey(
    "Give ClickHouse more disk: grow the disk of the server Docker Compose runs on, which holds the {{volume}} volume. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page.",
  ),
  slots: {
    volume: "clickhouse",
  },
};

/*
 * ClickHouse's disk on each install (#12783). The Helm chart grows
 * ClickHouse's volume in place when its storage class allows it, as
 * diagnose.sh says; Docker Compose keeps ClickHouse's data in a volume on
 * the server's own disk, which no setting of config.env sizes, and so does
 * the standalone quickstart (#13405). Keeping less telemetry is the other
 * way, on every install.
 */
export const INSTANCE_CAPACITY_CLICKHOUSE_DISK_SETTINGS: Readonly<
  Record<InstanceCapacitySettingInstall, InstanceCapacitySettingSentence>
> = {
  [ServerInstallKind.DockerCompose]: CLICKHOUSE_DISK_ON_DOCKER_COMPOSE,
  [ServerInstallKind.DockerComposeQuickstart]:
    CLICKHOUSE_DISK_ON_DOCKER_COMPOSE,
  [ServerInstallKind.Kubernetes]: {
    template: translationKey(
      "Give ClickHouse more disk: raise {{size}} in the Helm values ({{altinitySize}} with the Altinity operator) and run {{upgrade}}. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page.",
    ),
    slots: {
      size: "clickhouse.persistence.size",
      altinitySize: "clickhouseOperator.altinity.persistence.size",
      upgrade: "helm upgrade",
    },
  },
};

/*
 * PostgreSQL's disk (#12766), by where its volume is: the chart grows its
 * own PostgreSQL's claim, and CloudNativePG its volumes, in place when their
 * StorageClass allows it; a disk an operator sized is grown where PostgreSQL
 * runs, and its size set again, in the Helm values or config.env.
 */
const POSTGRES_DISK_CHART_SETTING: InstanceCapacitySettingSentence = {
  template: translationKey(
    "Give PostgreSQL more disk: raise {{size}} in the Helm values and run {{upgrade}}. Its volume grows in place when its StorageClass allows volume expansion.",
  ),
  slots: {
    size: POSTGRES_VOLUME_SETTINGS.chart,
    upgrade: "helm upgrade",
  },
};

const POSTGRES_DISK_CNPG_SETTING: InstanceCapacitySettingSentence = {
  template: translationKey(
    "Give PostgreSQL more disk: raise {{size}} in the Helm values and run {{upgrade}}. CloudNativePG grows its volumes in place when their StorageClass allows volume expansion.",
  ),
  slots: {
    size: POSTGRES_VOLUME_SETTINGS.cnpg,
    upgrade: "helm upgrade",
  },
};

export const INSTANCE_CAPACITY_POSTGRES_DISK_EXTERNAL_SETTINGS: Readonly<
  Record<InstanceCapacitySettingInstall, InstanceCapacitySettingSentence>
> = {
  [ServerInstallKind.DockerCompose]: {
    template: translationKey(
      "Give PostgreSQL more disk: grow the disk it keeps its data on, then set {{size}} in config.env to its new size.",
    ),
    slots: {
      size: POSTGRES_VOLUME_SETTINGS.compose,
    },
  },
  [ServerInstallKind.Kubernetes]: {
    template: translationKey(
      "Give PostgreSQL more disk: grow the disk it keeps its data on, then set {{size}} in the Helm values to its new size and run {{upgrade}}.",
    ),
    slots: {
      size: POSTGRES_VOLUME_SETTINGS.external,
      upgrade: "helm upgrade",
    },
  },
  /*
   * The quickstart's PostgreSQL is always one an operator sized: it reads
   * the size of its volume from POSTGRES_VOLUME_SIZE_BYTES in its .env.
   */
  [ServerInstallKind.DockerComposeQuickstart]: {
    template: translationKey(
      "Give PostgreSQL more disk: grow the disk it keeps its data on, then set {{size}} in .env beside compose.quickstart.yml to its new size, then run docker compose -f compose.quickstart.yml up -d.",
    ),
    slots: {
      size: POSTGRES_VOLUME_SETTINGS.compose,
    },
  },
};

/*
 * What gives the background jobs more room when who runs them is known
 * (queueJobsRunBy, #12931, #12914), on a server that cannot tell how it
 * was installed (#13030): both Docker Compose and Kubernetes, each named
 * with its own settings, for whoever runs the jobs.
 */
export const INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH: Readonly<
  Record<QueueJobsRunBy, InstanceCapacitySettingSentence>
> = {
  [QueueJobsRunBy.App]: {
    template: translationKey(
      "The app runs the background jobs: on Docker Compose, give it more memory and CPU or start the worker profile of docker-compose.scale.yml ({{composeFile}} and {{composeProfiles}} in config.env, with {{disableQueueWorkers}}); on Kubernetes, raise {{appReplicaCount}} ({{appKedaMaxReplicas}} with KEDA), or turn on the worker tier ({{workerEnabled}}).",
    ),
    slots: {
      composeFile: "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
      composeProfiles: "COMPOSE_PROFILES=worker",
      disableQueueWorkers: "DISABLE_QUEUE_WORKERS=true",
      appReplicaCount: "app.replicaCount",
      appKedaMaxReplicas: "app.keda.maxReplicas",
      workerEnabled: "worker.enabled",
    },
  },
  [QueueJobsRunBy.Workers]: {
    template: translationKey(
      "Let more workers run: on Docker Compose, raise {{workerReplicas}} or {{workerConcurrency}} in config.env; on Kubernetes, raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
    ),
    slots: {
      workerReplicas: "WORKER_REPLICAS",
      workerConcurrency: "WORKER_CONCURRENCY",
      kedaMaxReplicas: "worker.keda.maxReplicas",
      replicaCount: "worker.replicaCount",
    },
  },
  [QueueJobsRunBy.CriticalWorkers]: {
    template: translationKey(
      "Let more critical workers run: on Docker Compose, raise {{criticalWorkerReplicas}} in config.env; on Kubernetes, raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
    ),
    slots: {
      criticalWorkerReplicas: "CRITICAL_WORKER_REPLICAS",
      kedaMaxReplicas: "criticalWorker.keda.maxReplicas",
      replicaCount: "criticalWorker.replicaCount",
    },
  },
};

/*
 * The setting that gives each check more room. `template` and `slots`
 * name it in the words of both Docker Compose's config.env (and the
 * profiles of docker-compose.scale.yml) and the Helm chart's values
 * (HelmChart/Public/oneuptime/values.yaml): what a server that cannot tell
 * how it was installed says (#13030). `on` names it for each install only
 * (#12793): Docker Compose's config.env and the profiles of
 * docker-compose.scale.yml, never a Helm value; the Helm values, never
 * config.env; and the standalone quickstart's .env beside
 * compose.quickstart.yml, with docker compose -f compose.quickstart.yml
 * up -d to apply it, never config.env, npm or a Helm value (#13405). The
 * quickstart runs no PgBouncer, worker or telemetry writer of its own, and
 * one global probe.
 */
export const INSTANCE_CAPACITY_SETTINGS: Readonly<
  Record<
    InstanceCapacitySetting,
    InstanceCapacitySettingSentence & {
      on: Readonly<
        Record<InstanceCapacitySettingInstall, InstanceCapacitySettingSentence>
      >;
    }
  >
> = {
  [InstanceCapacitySetting.ValkeyMemory]: {
    template: translationKey(
      "Give Valkey more memory: raise {{memoryLimit}}, of which Valkey uses {{share}} ({{persistenceShare}} with persistence), or set {{maxmemory}}. On Docker Compose, raise {{compose}}. On an external Valkey, raise its {{external}}.",
    ),
    slots: {
      memoryLimit: "valkey.master.resources.limits.memory",
      maxmemory: "valkey.maxmemory",
      compose: "VALKEY_MAX_MEMORY",
      external: "maxmemory",
    },
    /*
     * Under the scale overlay (docker-compose.scale.yml) Valkey's
     * maxmemory is SCALE_VALKEY_MAX_MEMORY, 4gb when it is empty, and
     * VALKEY_MAX_MEMORY is not read.
     */
    on: {
      [ServerInstallKind.DockerCompose]: {
        template: translationKey(
          "Give Valkey more memory: raise {{compose}} in config.env, or {{scale}} when you run the scale overlay (docker-compose.scale.yml). On an external Valkey, raise its {{external}}.",
        ),
        slots: {
          compose: "VALKEY_MAX_MEMORY",
          scale: "SCALE_VALKEY_MAX_MEMORY",
          external: "maxmemory",
        },
      },
      [ServerInstallKind.Kubernetes]: {
        template: translationKey(
          "Give Valkey more memory: raise {{memoryLimit}}, of which Valkey uses {{share}} ({{persistenceShare}} with persistence), or set {{maxmemory}}. On an external Valkey, raise its {{external}}.",
        ),
        slots: {
          memoryLimit: "valkey.master.resources.limits.memory",
          maxmemory: "valkey.maxmemory",
          external: "maxmemory",
        },
      },
      // The quickstart's Valkey reads VALKEY_MAX_MEMORY: it has no scale overlay.
      [ServerInstallKind.DockerComposeQuickstart]: {
        template: translationKey(
          "Give Valkey more memory: raise {{compose}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. On an external Valkey, raise its {{external}}.",
        ),
        slots: {
          compose: "VALKEY_MAX_MEMORY",
          external: "maxmemory",
        },
      },
    },
  },
  [InstanceCapacitySetting.Workers]: {
    template: translationKey(
      "Let more workers run: on Docker Compose, start the worker profile of docker-compose.scale.yml and raise {{workerReplicas}}; on Kubernetes, raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
    ),
    slots: {
      workerReplicas: "WORKER_REPLICAS",
      kedaMaxReplicas: "worker.keda.maxReplicas",
      replicaCount: "worker.replicaCount",
    },
    /*
     * On Docker Compose the app runs the jobs, unless the worker profile
     * of docker-compose.scale.yml does: config.env's COMPOSE_FILE and
     * COMPOSE_PROFILES keep it on through npm start. On Kubernetes the
     * app pods run them while worker.enabled is false, as it is by
     * default. When OneUptime can tell which runs them, it names only
     * that one's setting (QUEUE_JOBS_SETTINGS, #12931), as the QueueBacklog
     * finding does.
     */
    on: {
      [ServerInstallKind.DockerCompose]: {
        template: translationKey(
          "Let more workers run: start the worker profile of docker-compose.scale.yml ({{composeFile}} and {{composeProfiles}} in config.env, with {{disableQueueWorkers}}) and raise {{workerReplicas}}, or let each run more jobs at once with {{workerConcurrency}}.",
        ),
        slots: {
          composeFile:
            "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
          composeProfiles: "COMPOSE_PROFILES=worker",
          disableQueueWorkers: "DISABLE_QUEUE_WORKERS=true",
          workerReplicas: "WORKER_REPLICAS",
          workerConcurrency: "WORKER_CONCURRENCY",
        },
      },
      [ServerInstallKind.Kubernetes]: {
        template: translationKey(
          "Let more workers run: raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}. While {{workerEnabled}} is false, the app pods run the jobs: raise {{appReplicaCount}}, or turn the worker tier on.",
        ),
        slots: {
          kedaMaxReplicas: "worker.keda.maxReplicas",
          replicaCount: "worker.replicaCount",
          workerEnabled: "worker.enabled",
          appReplicaCount: "app.replicaCount",
        },
      },
      /*
       * The quickstart runs no worker containers: its app works every
       * queue unless its .env says otherwise, which QUEUE_JOBS_SETTINGS
       * words once who runs the jobs is known.
       */
      [ServerInstallKind.DockerComposeQuickstart]:
        QUEUE_JOBS_SETTINGS[ServerInstallKind.DockerComposeQuickstart][
          QueueJobsRunBy.App
        ],
    },
  },
  [InstanceCapacitySetting.TelemetryWriters]: {
    template: translationKey(
      "The telemetry writers are turning inserts away: on Docker Compose, raise {{composeReplicaCount}} in config.env; on Kubernetes, raise {{replicaCount}} in the Helm values.",
    ),
    slots: {
      composeReplicaCount: "TELEMETRY_WRITER_REPLICAS",
      replicaCount: "telemetryWriter.replicaCount",
    },
    on: {
      [ServerInstallKind.DockerCompose]: {
        template: translationKey(
          "The telemetry writers are turning inserts away: raise {{replicaCount}} in config.env.",
        ),
        slots: {
          replicaCount: "TELEMETRY_WRITER_REPLICAS",
        },
      },
      [ServerInstallKind.Kubernetes]: {
        template: translationKey(
          "The telemetry writers are turning inserts away: raise {{replicaCount}}.",
        ),
        slots: {
          replicaCount: "telemetryWriter.replicaCount",
        },
      },
      // The quickstart's app writes telemetry itself, unless its .env names writers.
      [ServerInstallKind.DockerComposeQuickstart]: {
        template: translationKey(
          "The telemetry writers are turning inserts away. The quickstart runs none of its own: these are the ones {{writerUrl}} in .env beside compose.quickstart.yml names. Give them more room where they run, or remove {{writerUrl}} so the app inserts telemetry itself, then run docker compose -f compose.quickstart.yml up -d.",
        ),
        slots: {
          writerUrl: "TELEMETRY_WRITER_URL",
        },
      },
    },
  },
  [InstanceCapacitySetting.PgBouncer]: {
    template: translationKey(
      "Turn on PgBouncer or raise PostgreSQL's connection limit: on Docker Compose, start the pgbouncer profile of docker-compose.scale.yml or raise {{composeMaxConnections}} in config.env; on Kubernetes, set {{pgbouncer}}, lower {{maxOpenConnections}}, or raise PostgreSQL's {{maxConnections}}.",
    ),
    slots: {
      composeMaxConnections: "POSTGRES_MAX_CONNECTIONS",
      pgbouncer: "pgbouncer.enabled: true",
      maxOpenConnections: "deployment.databaseMaxOpenConnections",
      maxConnections: "max_connections",
    },
    // Docker Compose sets no pool size of its own on the app.
    on: {
      [ServerInstallKind.DockerCompose]: {
        template: translationKey(
          "Turn on PgBouncer: start the pgbouncer profile of docker-compose.scale.yml ({{composeFile}} and {{composeProfiles}} in config.env), with {{databaseHost}} and {{databasePort}}. Or raise PostgreSQL's {{maxConnections}}.",
        ),
        slots: {
          composeFile:
            "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
          composeProfiles: "COMPOSE_PROFILES=pgbouncer",
          databaseHost: "DATABASE_HOST=pgbouncer",
          databasePort: "DATABASE_PORT=6432",
          maxConnections: "POSTGRES_MAX_CONNECTIONS",
        },
      },
      [ServerInstallKind.Kubernetes]: {
        template: translationKey(
          "Turn on PgBouncer ({{pgbouncer}}), lower {{maxOpenConnections}}, or raise PostgreSQL's {{maxConnections}}.",
        ),
        slots: {
          pgbouncer: "pgbouncer.enabled: true",
          maxOpenConnections: "deployment.databaseMaxOpenConnections",
          maxConnections: "max_connections",
        },
      },
      // The quickstart has no PgBouncer to turn on.
      [ServerInstallKind.DockerComposeQuickstart]: {
        template: translationKey(
          "Raise PostgreSQL's {{maxConnections}} in .env beside compose.quickstart.yml, or lower the connections the app opens with {{maxOpenConnections}}, then run docker compose -f compose.quickstart.yml up -d.",
        ),
        slots: {
          maxConnections: "POSTGRES_MAX_CONNECTIONS",
          maxOpenConnections: "DATABASE_MAX_OPEN_CONNECTIONS",
        },
      },
    },
  },
  /*
   * Behind PgBouncer (#12913): its pool binds, not max_connections alone,
   * so its size together with what PostgreSQL allows, or a PostgreSQL
   * that answers sooner. Never to turn PgBouncer on: it runs.
   */
  [InstanceCapacitySetting.PgBouncerPools]: {
    template: translationKey(
      "Give PgBouncer's pool more connections: raise {{poolSize}} and {{maxDbConnections}} together with PostgreSQL's {{maxConnections}} ({{composePoolSize}}, {{composeMaxDbConnections}} and {{composeMaxConnections}} in config.env on Docker Compose). Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
    ),
    slots: {
      poolSize: "pgbouncer.defaultPoolSize",
      maxDbConnections: "pgbouncer.maxDbConnections",
      maxConnections: "max_connections",
      composePoolSize: "PGBOUNCER_DEFAULT_POOL_SIZE",
      composeMaxDbConnections: "PGBOUNCER_MAX_DB_CONNECTIONS",
      composeMaxConnections: "POSTGRES_MAX_CONNECTIONS",
    },
    on: {
      [ServerInstallKind.DockerCompose]: {
        template: translationKey(
          "Give PgBouncer's pool more connections: raise {{poolSize}} and {{maxDbConnections}} in config.env together with {{maxConnections}}. Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
        ),
        slots: {
          poolSize: "PGBOUNCER_DEFAULT_POOL_SIZE",
          maxDbConnections: "PGBOUNCER_MAX_DB_CONNECTIONS",
          maxConnections: "POSTGRES_MAX_CONNECTIONS",
        },
      },
      [ServerInstallKind.Kubernetes]: {
        template: translationKey(
          "Give PgBouncer's pool more connections: raise {{poolSize}} and {{maxDbConnections}} together with PostgreSQL's {{maxConnections}}, and run {{upgrade}}. Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
        ),
        slots: {
          poolSize: "pgbouncer.defaultPoolSize",
          maxDbConnections: "pgbouncer.maxDbConnections",
          maxConnections: "max_connections",
          upgrade: "helm upgrade",
        },
      },
      /*
       * A PgBouncer the quickstart's .env points DATABASE_HOST at is one of
       * your own: its settings are its own, PostgreSQL's in .env.
       */
      [ServerInstallKind.DockerComposeQuickstart]: {
        template: translationKey(
          "Give PgBouncer's pool more connections: raise its {{poolSize}} and {{maxDbConnections}} where it runs, together with PostgreSQL's {{maxConnections}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
        ),
        slots: {
          poolSize: "default_pool_size",
          maxDbConnections: "max_db_connections",
          maxConnections: "POSTGRES_MAX_CONNECTIONS",
        },
      },
    },
  },
  /*
   * PostgreSQL's disk (#12766): the chart's own PostgreSQL and
   * CloudNativePG are Kubernetes' only, so on Docker Compose each names
   * config.env's size, as a disk an operator sized does there; a disk an
   * operator sized names this install's setting.
   */
  [InstanceCapacitySetting.PostgresDiskChart]: {
    ...POSTGRES_DISK_CHART_SETTING,
    on: {
      [ServerInstallKind.DockerCompose]:
        INSTANCE_CAPACITY_POSTGRES_DISK_EXTERNAL_SETTINGS[
          ServerInstallKind.DockerCompose
        ],
      [ServerInstallKind.Kubernetes]: POSTGRES_DISK_CHART_SETTING,
      [ServerInstallKind.DockerComposeQuickstart]:
        INSTANCE_CAPACITY_POSTGRES_DISK_EXTERNAL_SETTINGS[
          ServerInstallKind.DockerComposeQuickstart
        ],
    },
  },
  [InstanceCapacitySetting.PostgresDiskCnpg]: {
    ...POSTGRES_DISK_CNPG_SETTING,
    on: {
      [ServerInstallKind.DockerCompose]:
        INSTANCE_CAPACITY_POSTGRES_DISK_EXTERNAL_SETTINGS[
          ServerInstallKind.DockerCompose
        ],
      [ServerInstallKind.Kubernetes]: POSTGRES_DISK_CNPG_SETTING,
      [ServerInstallKind.DockerComposeQuickstart]:
        INSTANCE_CAPACITY_POSTGRES_DISK_EXTERNAL_SETTINGS[
          ServerInstallKind.DockerComposeQuickstart
        ],
    },
  },
  [InstanceCapacitySetting.PostgresDiskExternal]: {
    template: translationKey(
      "Give PostgreSQL more disk: grow the disk it keeps its data on, then set its new size: {{helmSize}} in the Helm values, or {{composeSize}} in config.env on Docker Compose.",
    ),
    slots: {
      helmSize: POSTGRES_VOLUME_SETTINGS.external,
      composeSize: POSTGRES_VOLUME_SETTINGS.compose,
    },
    on: INSTANCE_CAPACITY_POSTGRES_DISK_EXTERNAL_SETTINGS,
  },
  /*
   * ClickHouse's disk (#12783): the result's setting is already this
   * install's, and `on` names each install's sentence as the other
   * settings' do (#12793).
   */
  [InstanceCapacitySetting.ClickhouseDiskKubernetes]: {
    ...INSTANCE_CAPACITY_CLICKHOUSE_DISK_SETTINGS[ServerInstallKind.Kubernetes],
    on: INSTANCE_CAPACITY_CLICKHOUSE_DISK_SETTINGS,
  },
  [InstanceCapacitySetting.ClickhouseDiskDockerCompose]: {
    ...INSTANCE_CAPACITY_CLICKHOUSE_DISK_SETTINGS[
      ServerInstallKind.DockerCompose
    ],
    on: INSTANCE_CAPACITY_CLICKHOUSE_DISK_SETTINGS,
  },
  [InstanceCapacitySetting.ClickhouseDisk]: {
    template: translationKey(
      "Give ClickHouse more disk: on Kubernetes, raise {{size}} in the Helm values and run {{upgrade}}; on Docker Compose, grow the server's disk. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page.",
    ),
    slots: {
      size: "clickhouse.persistence.size",
      upgrade: "helm upgrade",
    },
    on: INSTANCE_CAPACITY_CLICKHOUSE_DISK_SETTINGS,
  },
  /*
   * The check names the global probe furthest behind, whichever it is, and
   * Docker Compose runs two, each set by its own settings in config.env: so
   * both, each with the GLOBAL_PROBE_n_NAME it goes with, never probe-1's
   * for probe-2 (#11880).
   */
  [InstanceCapacitySetting.ProbeCapacity]: {
    template: translationKey(
      "Run more replicas of the probe, or let it check more monitors at once: raise its {{replicaCount}}, {{monitoringWorkers}} or {{monitorFetchLimit}} in the Helm values. On Docker Compose, raise {{compose1}} if {{name1}} is the probe's name, or {{compose2}} if {{name2}} is.",
    ),
    slots: {
      replicaCount: "replicaCount",
      monitoringWorkers: "monitoringWorkers",
      monitorFetchLimit: "monitorFetchLimit",
      compose1: "GLOBAL_PROBE_1_MONITORING_WORKERS",
      name1: "GLOBAL_PROBE_1_NAME",
      compose2: "GLOBAL_PROBE_2_MONITORING_WORKERS",
      name2: "GLOBAL_PROBE_2_NAME",
    },
    on: {
      [ServerInstallKind.DockerCompose]: {
        template: translationKey(
          "Let the probe check more monitors at once, and give it the CPU and memory to match: raise {{compose1}} in config.env if {{name1}} is the probe's name, or {{compose2}} if {{name2}} is.",
        ),
        slots: {
          compose1: "GLOBAL_PROBE_1_MONITORING_WORKERS",
          name1: "GLOBAL_PROBE_1_NAME",
          compose2: "GLOBAL_PROBE_2_MONITORING_WORKERS",
          name2: "GLOBAL_PROBE_2_NAME",
        },
      },
      [ServerInstallKind.Kubernetes]: {
        template: translationKey(
          "Run more replicas of the probe, or let it check more monitors at once: raise its {{replicaCount}}, {{monitoringWorkers}} or {{monitorFetchLimit}} in the Helm values.",
        ),
        slots: {
          replicaCount: "replicaCount",
          monitoringWorkers: "monitoringWorkers",
          monitorFetchLimit: "monitorFetchLimit",
        },
      },
      // The quickstart runs one global probe, probe-1.
      [ServerInstallKind.DockerComposeQuickstart]: {
        template: translationKey(
          "Let the probe check more monitors at once, and give it the CPU and memory to match: raise {{compose1}} in .env beside compose.quickstart.yml if {{name1}} is the probe's name, then run docker compose -f compose.quickstart.yml up -d.",
        ),
        slots: {
          compose1: "GLOBAL_PROBE_1_MONITORING_WORKERS",
          name1: "GLOBAL_PROBE_1_NAME",
        },
      },
    },
  },
};

const isFiniteNumber: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value);
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const isOneOf: <T extends string>(
  values: Record<string, T>,
  value: unknown,
) => value is T = <T extends string>(
  values: Record<string, T>,
  value: unknown,
): value is T => {
  return (Object.values(values) as Array<string>).includes(value as string);
};

const readCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return isFiniteNumber(value) && value >= 0 ? value : null;
};

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, 500) : null;
};

export default class InstanceCapacityUtil {
  // Every check's outcome, in INSTANCE_CAPACITY_CHECKS' order.
  public static evaluate(data: {
    facts: InstanceCapacityFacts;
    nearLimitBefore?: InstanceCapacityNearLimitBefore | undefined;
  }): Array<InstanceCapacityResult> {
    const before: InstanceCapacityNearLimitBefore = data.nearLimitBefore || {};
    const installKind: ServerInstallKind | undefined = data.facts.installKind;

    const results: Array<InstanceCapacityResult> = [
      InstanceCapacityUtil.evaluateValkey({
        readings: data.facts.valkey,
        refusePercent: data.facts.valkeyRefusePercent,
        wasNearLimit: Boolean(before[InstanceCapacityCheck.ValkeyMemory]),
      }),
      InstanceCapacityUtil.evaluateQueues({
        readings: data.facts.queues,
        isTelemetryWriterShedding: data.facts.isTelemetryWriterShedding,
        wasNearLimit: Boolean(before[InstanceCapacityCheck.QueueBacklog]),
      }),
      InstanceCapacityUtil.evaluatePostgres({
        reading: data.facts.postgres,
        pgbouncer: data.facts.pgbouncer,
        wasNearLimit: Boolean(
          before[InstanceCapacityCheck.PostgresConnections],
        ),
      }),
      InstanceCapacityUtil.evaluatePostgresDisk({
        reading: data.facts.postgresDisk,
        wasNearLimit: Boolean(before[InstanceCapacityCheck.PostgresDisk]),
      }),
      InstanceCapacityUtil.evaluateClickhouseDisk({
        readings: data.facts.clickhouseDisks,
        settings: data.facts.clickhouseDiskSettings,
        installKind: data.facts.installKind,
        wasNearLimit: Boolean(before[InstanceCapacityCheck.ClickhouseDisk]),
      }),
      InstanceCapacityUtil.evaluateProbes({
        readings: data.facts.probes,
        hasGlobalProbes: data.facts.hasGlobalProbes,
        wasNearLimit: Boolean(before[InstanceCapacityCheck.ProbeBacklog]),
      }),
    ];

    const queueJobsRunBy: QueueJobsRunBy | undefined =
      data.facts.queueJobsRunBy;

    /*
     * Each setting in the words of this install (#12793), and the
     * workers' in the words of who runs the jobs of the queue named
     * (#12931): the critical workers, for a queue left to them (#12914).
     */
    return installKind || queueJobsRunBy
      ? results.map(
          (result: InstanceCapacityResult): InstanceCapacityResult => {
            const runBy: QueueJobsRunBy | undefined = getQueueJobsRunByOf({
              queue: result.queue?.queue,
              runBy: queueJobsRunBy,
              criticalWorkerQueues: data.facts.criticalWorkerQueues,
            });

            return {
              ...result,
              ...(installKind ? { installKind: installKind } : {}),
              ...(runBy && result.setting === InstanceCapacitySetting.Workers
                ? { queueJobsRunBy: runBy }
                : {}),
            };
          },
        )
      : results;
  }

  /*
   * Whether a share is near its limit: from `nearLimit` up while it was
   * not, and until it falls below `healthyBelow` once it was.
   */
  public static isPercentNearLimit(data: {
    percent: number;
    wasNearLimit: boolean;
    nearLimit: number;
    healthyBelow: number;
  }): boolean {
    return data.wasNearLimit
      ? data.percent >= data.healthyBelow
      : data.percent >= data.nearLimit;
  }

  /*
   * Valkey memory, of every Valkey this server uses. One near its limit -
   * or with no maxmemory at all - is near the limit, and the result names
   * it; one that could not be read leaves the check Unknown unless another
   * is near, so a Valkey that is down never reads as healthy.
   *
   * Ingest refuses bulk telemetry at `refusePercent` of the maxmemory of the
   * Valkey that holds the queues - the queue Valkey, where there is one -
   * and never on one with no maxmemory (TelemetryIngestShedding). So a
   * result carries that share only when it names that Valkey, and names it
   * first once it is already refusing, even beside a fuller one.
   */
  public static evaluateValkey(data: {
    readings: Array<InstanceCapacityValkeyReading>;
    refusePercent: number;
    wasNearLimit: boolean;
  }): InstanceCapacityResult {
    const refusePercent: number =
      isFiniteNumber(data.refusePercent) && data.refusePercent > 0
        ? data.refusePercent
        : 0;
    const queuesValkey: InstanceCapacityValkey = data.readings.some(
      (reading: InstanceCapacityValkeyReading): boolean => {
        return reading.instance === InstanceCapacityValkey.QueueValkey;
      },
    )
      ? InstanceCapacityValkey.QueueValkey
      : InstanceCapacityValkey.Valkey;
    const base: InstanceCapacityResult = {
      check: InstanceCapacityCheck.ValkeyMemory,
      state: InstanceCapacityState.Unknown,
      setting: InstanceCapacitySetting.ValkeyMemory,
      refusePercent: refusePercent,
    };

    const isIngestMeasured: (
      detail: InstanceCapacityValkeyDetail,
    ) => boolean = (detail: InstanceCapacityValkeyDetail): boolean => {
      return detail.instance === queuesValkey && detail.percent !== null;
    };

    const named: (
      state: InstanceCapacityState,
      detail: InstanceCapacityValkeyDetail,
    ) => InstanceCapacityResult = (
      state: InstanceCapacityState,
      detail: InstanceCapacityValkeyDetail,
    ): InstanceCapacityResult => {
      return {
        ...base,
        state: state,
        valkey: detail,
        refusePercent: isIngestMeasured(detail) ? refusePercent : 0,
      };
    };

    const read: Array<InstanceCapacityValkeyDetail> = [];
    let isAnyUnread: boolean = data.readings.length === 0;

    for (const reading of data.readings) {
      if (
        !isFiniteNumber(reading.usedBytes) ||
        !isFiniteNumber(reading.maxBytes) ||
        reading.usedBytes < 0 ||
        reading.maxBytes < 0
      ) {
        isAnyUnread = true;
        continue;
      }

      read.push({
        instance: reading.instance,
        usedBytes: reading.usedBytes,
        maxBytes: reading.maxBytes,
        percent:
          reading.maxBytes > 0
            ? (reading.usedBytes / reading.maxBytes) * 100
            : null,
      });
    }

    const nearByShare: Array<InstanceCapacityValkeyDetail> = read.filter(
      (detail: InstanceCapacityValkeyDetail): boolean => {
        return (
          detail.percent !== null &&
          InstanceCapacityUtil.isPercentNearLimit({
            percent: detail.percent,
            wasNearLimit: data.wasNearLimit,
            nearLimit: VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
            healthyBelow: VALKEY_MEMORY_HEALTHY_BELOW_PERCENT,
          })
        );
      },
    );

    // The one ingest already refuses telemetry on, else the fullest.
    const refusing: InstanceCapacityValkeyDetail | undefined = nearByShare.find(
      (detail: InstanceCapacityValkeyDetail): boolean => {
        return (
          isIngestMeasured(detail) &&
          refusePercent > 0 &&
          (detail.percent ?? 0) >= refusePercent
        );
      },
    );
    const nearest: InstanceCapacityValkeyDetail | undefined =
      refusing || InstanceCapacityUtil.fullestValkey(nearByShare);

    if (nearest) {
      return named(InstanceCapacityState.NearLimit, nearest);
    }

    const withoutLimit: InstanceCapacityValkeyDetail | undefined = read.find(
      (detail: InstanceCapacityValkeyDetail): boolean => {
        return detail.percent === null;
      },
    );

    if (withoutLimit) {
      return named(InstanceCapacityState.NearLimit, withoutLimit);
    }

    const fullest: InstanceCapacityValkeyDetail | undefined =
      InstanceCapacityUtil.fullestValkey(read);

    if (isAnyUnread || !fullest) {
      return base;
    }

    return named(InstanceCapacityState.Healthy, fullest);
  }

  /*
   * Background jobs: near the limit while a queue's oldest job has waited
   * past that queue's own limit (QueueWait, #12931), naming the queue
   * furthest past it - one whose oldest job has waited
   * QUEUE_BACKLOG_CRITICAL_MS first, so the email is critical whenever a
   * queue is (#12768); otherwise the queue whose oldest job has waited
   * longest. One that could not be read leaves the check Unknown unless
   * another is behind. While a telemetry writer turns inserts away, a
   * Telemetry queue that waits is theirs to fix, not the workers'.
   */
  public static evaluateQueues(data: {
    readings: Array<InstanceCapacityQueueReading>;
    isTelemetryWriterShedding: boolean;
    wasNearLimit: boolean;
  }): InstanceCapacityResult {
    const base: InstanceCapacityResult = {
      check: InstanceCapacityCheck.QueueBacklog,
      state: InstanceCapacityState.Unknown,
      setting: InstanceCapacitySetting.Workers,
    };

    let oldest: InstanceCapacityQueueDetail | null = null;
    let furthestPastLimit: InstanceCapacityQueueDetail | null = null;
    let isAnyUnread: boolean = data.readings.length === 0;
    const isCriticalWait: (detail: InstanceCapacityQueueDetail) => boolean = (
      detail: InstanceCapacityQueueDetail,
    ): boolean => {
      return detail.oldestWaitingMs >= QUEUE_BACKLOG_CRITICAL_MS;
    };

    for (const reading of data.readings) {
      if (
        !isFiniteNumber(reading.oldestWaitingMs) ||
        reading.oldestWaitingMs < 0
      ) {
        isAnyUnread = true;
        continue;
      }

      const detail: InstanceCapacityQueueDetail = {
        queue: reading.queue,
        oldestWaitingMs: reading.oldestWaitingMs,
      };

      if (!oldest || detail.oldestWaitingMs > oldest.oldestWaitingMs) {
        oldest = detail;
      }

      if (
        isQueueWaitNearLimit({
          queue: detail.queue,
          oldestWaitingMs: detail.oldestWaitingMs,
          wasNearLimit: data.wasNearLimit,
        }) &&
        (!furthestPastLimit ||
          (isCriticalWait(detail) !== isCriticalWait(furthestPastLimit)
            ? isCriticalWait(detail)
            : getQueueWaitShareOfLimit(detail) >
              getQueueWaitShareOfLimit(furthestPastLimit)))
      ) {
        furthestPastLimit = detail;
      }
    }

    const isNearLimit: boolean = Boolean(furthestPastLimit);
    const named: InstanceCapacityQueueDetail | null =
      furthestPastLimit || oldest;

    if (!named || (!isNearLimit && isAnyUnread)) {
      return base;
    }

    return {
      ...base,
      state: isNearLimit
        ? InstanceCapacityState.NearLimit
        : InstanceCapacityState.Healthy,
      queue: named,
      setting:
        data.isTelemetryWriterShedding &&
        named.queue === INSTANCE_CAPACITY_TELEMETRY_QUEUE
          ? InstanceCapacitySetting.TelemetryWriters
          : InstanceCapacitySetting.Workers,
    };
  }

  /*
   * PostgreSQL's connections in use, against what OneUptime's role can
   * open; behind PgBouncer, its pools instead (evaluatePgBouncer, #12913).
   */
  public static evaluatePostgres(data: {
    reading: InstanceCapacityPostgresReading | null;
    // Left out where OneUptime reaches PostgreSQL directly.
    pgbouncer?: InstanceCapacityPgBouncerReading | null | undefined;
    wasNearLimit: boolean;
  }): InstanceCapacityResult {
    if (data.pgbouncer !== undefined) {
      return InstanceCapacityUtil.evaluatePgBouncer({
        reading: data.pgbouncer,
        wasNearLimit: data.wasNearLimit,
      });
    }

    const base: InstanceCapacityResult = {
      check: InstanceCapacityCheck.PostgresConnections,
      state: InstanceCapacityState.Unknown,
      setting: InstanceCapacitySetting.PgBouncer,
    };

    if (
      !data.reading ||
      !isFiniteNumber(data.reading.inUse) ||
      !isFiniteNumber(data.reading.max) ||
      data.reading.inUse < 0 ||
      data.reading.max <= 0
    ) {
      return base;
    }

    const percent: number = (data.reading.inUse / data.reading.max) * 100;

    return {
      ...base,
      state: InstanceCapacityUtil.isPercentNearLimit({
        percent: percent,
        wasNearLimit: data.wasNearLimit,
        nearLimit: POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
        healthyBelow: POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT,
      })
        ? InstanceCapacityState.NearLimit
        : InstanceCapacityState.Healthy,
      postgres: {
        inUse: data.reading.inUse,
        max: data.reading.max,
        percent: percent,
      },
    };
  }

  /*
   * PostgreSQL's connections behind PgBouncer (#12913): judged by its pool
   * - the clients waiting in it for a connection, and how long - never by
   * PostgreSQL's own count, which stops where the pool holds it. A pool
   * that is full with no client waiting is healthy. Unknown while
   * PgBouncer could not be read.
   */
  public static evaluatePgBouncer(data: {
    reading: InstanceCapacityPgBouncerReading | null;
    wasNearLimit: boolean;
  }): InstanceCapacityResult {
    const base: InstanceCapacityResult = {
      check: InstanceCapacityCheck.PostgresConnections,
      state: InstanceCapacityState.Unknown,
      setting: InstanceCapacitySetting.PgBouncerPools,
    };
    const reading: InstanceCapacityPgBouncerReading | null = data.reading;

    if (
      !reading ||
      !Array.isArray(reading.clientsWaiting) ||
      reading.clientsWaiting.length === 0 ||
      !isFiniteNumber(reading.maxWaitMs) ||
      reading.maxWaitMs < 0
    ) {
      return base;
    }

    const pgbouncer: InstanceCapacityPgBouncerReading = {
      clientsWaiting: reading.clientsWaiting.map((count: number): number => {
        return readCount(count) ?? 0;
      }),
      maxWaitMs: reading.maxWaitMs,
      serverConnections: readCount(reading.serverConnections),
      poolSize: readCount(reading.poolSize),
    };

    return {
      ...base,
      state: isPgBouncerNearLimit({
        reading: pgbouncer,
        wasNearLimit: data.wasNearLimit,
      })
        ? InstanceCapacityState.NearLimit
        : InstanceCapacityState.Healthy,
      pgbouncer: pgbouncer,
    };
  }

  /*
   * PostgreSQL's disk (#12766): what its databases and WAL take of its
   * volume. Nothing to measure where the install does not tell the size of
   * the volume - a stock Docker Compose install, whose disk ClickHouse's
   * check watches - so an open notification resolves; Unknown while its
   * databases could not be read.
   */
  public static evaluatePostgresDisk(data: {
    reading: InstanceCapacityPostgresDiskReading | null | undefined;
    wasNearLimit: boolean;
  }): InstanceCapacityResult {
    const base: InstanceCapacityResult = {
      check: InstanceCapacityCheck.PostgresDisk,
      state: InstanceCapacityState.Unknown,
      setting: InstanceCapacityUtil.getPostgresDiskSetting(
        data.reading?.source,
      ),
    };

    if (data.reading && data.reading.totalBytes === null) {
      return { ...base, isNotApplicable: true };
    }

    if (
      !data.reading ||
      !isFiniteNumber(data.reading.totalBytes) ||
      !isFiniteNumber(data.reading.usedBytes) ||
      data.reading.totalBytes <= 0 ||
      data.reading.usedBytes < 0
    ) {
      return base;
    }

    const usedBytes: number = Math.min(
      data.reading.usedBytes,
      data.reading.totalBytes,
    );
    const percent: number = (usedBytes / data.reading.totalBytes) * 100;

    return {
      ...base,
      state: InstanceCapacityUtil.isPercentNearLimit({
        percent: percent,
        wasNearLimit: data.wasNearLimit,
        nearLimit: POSTGRES_DISK_NEAR_LIMIT_PERCENT,
        healthyBelow: POSTGRES_DISK_HEALTHY_BELOW_PERCENT,
      })
        ? InstanceCapacityState.NearLimit
        : InstanceCapacityState.Healthy,
      postgresDisk: {
        usedBytes: usedBytes,
        totalBytes: data.reading.totalBytes,
        percent: percent,
      },
    };
  }

  // The setting that grows PostgreSQL's volume, by where it is (#12766).
  public static getPostgresDiskSetting(
    source: PostgresVolumeSource | undefined,
  ): InstanceCapacitySetting {
    if (source === PostgresVolumeSource.Chart) {
      return InstanceCapacitySetting.PostgresDiskChart;
    }

    if (source === PostgresVolumeSource.Cnpg) {
      return InstanceCapacitySetting.PostgresDiskCnpg;
    }

    return InstanceCapacitySetting.PostgresDiskExternal;
  }

  /*
   * The share of ClickHouse's disk it is near its limit from: the ClickHouse
   * page's threshold, when it is a share a person could set (1 to 100).
   */
  public static getClickhouseDiskNearLimitPercent(
    settings: InstanceCapacityClickhouseDiskSettings | undefined,
  ): number {
    const percent: number | undefined = settings?.nearLimitPercent;

    return isFiniteNumber(percent) && percent >= 1 && percent <= 100
      ? percent
      : CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT;
  }

  // Healthy again below: five points under where it got near, at least 1%.
  public static getHealthyBelowPercent(nearLimitPercent: number): number {
    return Math.max(1, nearLimitPercent - CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT);
  }

  // Critical from 90%, or from the threshold when a master admin set it higher.
  public static getCriticalPercent(nearLimitPercent: number): number {
    return Math.max(CLICKHOUSE_DISK_CRITICAL_PERCENT, nearLimitPercent);
  }

  // The setting that gives ClickHouse's disk room, on this kind of install.
  public static getClickhouseDiskSetting(
    installKind: ServerInstallKind | undefined,
  ): InstanceCapacitySetting {
    if (installKind === ServerInstallKind.Kubernetes) {
      return InstanceCapacitySetting.ClickhouseDiskKubernetes;
    }

    if (installKind === ServerInstallKind.DockerCompose) {
      return InstanceCapacitySetting.ClickhouseDiskDockerCompose;
    }

    return InstanceCapacitySetting.ClickhouseDisk;
  }

  /*
   * ClickHouse's disk: every writable local disk of every shard and
   * replica, since one full disk stops the inserts its replica takes,
   * however much room the others have. Disks that could not be read leave
   * the check Unknown, and so does a ClickHouse that answered with no
   * writable local disk at all: nothing was measured, so nothing is said
   * either way, and an open notification holds.
   *
   * A disk is near its limit from the ClickHouse page's threshold, or once
   * it is forecast to fill within CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS
   * (#12799), and healthy again by its forecast from
   * CLICKHOUSE_DISK_FORECAST_HEALTHY_FROM_DAYS; critical from
   * getCriticalPercent, or within CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS.
   * The result names the disk nearest its limit - critical first, then near
   * it, then the fullest - so with no forecast it names the fullest, as it
   * always has.
   */
  public static evaluateClickhouseDisk(data: {
    readings: Array<InstanceCapacityClickhouseDiskReading> | null | undefined;
    settings?: InstanceCapacityClickhouseDiskSettings | undefined;
    installKind?: ServerInstallKind | undefined;
    wasNearLimit: boolean;
  }): InstanceCapacityResult {
    const nearLimitPercent: number =
      InstanceCapacityUtil.getClickhouseDiskNearLimitPercent(data.settings);
    const base: InstanceCapacityResult = {
      check: InstanceCapacityCheck.ClickhouseDisk,
      state: InstanceCapacityState.Unknown,
      setting: InstanceCapacityUtil.getClickhouseDiskSetting(data.installKind),
      nearLimitPercent: nearLimitPercent,
    };

    let named: InstanceCapacityClickhouseDiskDetail | null = null;
    let namedLevel: number = -1;

    for (const reading of data.readings || []) {
      if (
        !isFiniteNumber(reading.usedBytes) ||
        !isFiniteNumber(reading.totalBytes) ||
        reading.usedBytes < 0 ||
        reading.totalBytes <= 0
      ) {
        continue;
      }

      const usedBytes: number = Math.min(reading.usedBytes, reading.totalBytes);
      const disk: InstanceCapacityClickhouseDiskDetail = {
        host: reading.host,
        diskName: reading.diskName,
        usedBytes: usedBytes,
        totalBytes: reading.totalBytes,
        percent: (usedBytes / reading.totalBytes) * 100,
        ...(reading.forecast ? { forecast: reading.forecast } : {}),
      };
      const level: number = InstanceCapacityUtil.getClickhouseDiskLevel({
        disk: disk,
        nearLimitPercent: nearLimitPercent,
        wasNearLimit: data.wasNearLimit,
      });

      if (
        !named ||
        level > namedLevel ||
        (level === namedLevel && disk.percent > named.percent)
      ) {
        named = disk;
        namedLevel = level;
      }
    }

    if (!named) {
      return base;
    }

    return {
      ...base,
      state:
        namedLevel > 0
          ? InstanceCapacityState.NearLimit
          : InstanceCapacityState.Healthy,
      clickhouseDisk: named,
      ...(named.forecast ? { forecast: named.forecast } : {}),
    };
  }

  /*
   * How near one ClickHouse disk is to its limit: 2 critical, 1 near it,
   * 0 healthy - by how full it is, with its hysteresis, and by when it
   * fills.
   */
  public static getClickhouseDiskLevel(data: {
    disk: InstanceCapacityClickhouseDiskDetail;
    nearLimitPercent: number;
    wasNearLimit: boolean;
  }): number {
    const days: number | null = getInstanceCapacityForecastDays(
      data.disk.forecast,
    );

    if (
      data.disk.percent >=
        InstanceCapacityUtil.getCriticalPercent(data.nearLimitPercent) ||
      (days !== null && days < CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS)
    ) {
      return 2;
    }

    const isNearByShare: boolean = InstanceCapacityUtil.isPercentNearLimit({
      percent: data.disk.percent,
      wasNearLimit: data.wasNearLimit,
      nearLimit: data.nearLimitPercent,
      healthyBelow: InstanceCapacityUtil.getHealthyBelowPercent(
        data.nearLimitPercent,
      ),
    });
    const isNearByForecast: boolean =
      days !== null &&
      days <
        (data.wasNearLimit
          ? CLICKHOUSE_DISK_FORECAST_HEALTHY_FROM_DAYS
          : CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS);

    return isNearByShare || isNearByForecast ? 1 : 0;
  }

  /*
   * Whether one global probe is near its limit: at least
   * PROBE_BACKLOG_NEAR_LIMIT_PERCENT of its monitors late, and at least
   * PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS of them; once it was, until
   * fewer than PROBE_BACKLOG_HEALTHY_BELOW_PERCENT are.
   */
  public static isProbeNearLimit(data: {
    probe: InstanceCapacityProbeDetail;
    wasNearLimit: boolean;
  }): boolean {
    if (data.probe.monitors <= 0) {
      return false;
    }

    if (data.wasNearLimit) {
      return data.probe.percent >= PROBE_BACKLOG_HEALTHY_BELOW_PERCENT;
    }

    return (
      data.probe.percent >= PROBE_BACKLOG_NEAR_LIMIT_PERCENT &&
      data.probe.late >= PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS
    );
  }

  /*
   * The connected global probes: the one furthest behind. None connected
   * is Unknown - a probe that went away says more on its own (the server
   * alerts and Global Probes) - and, on a server with no global probe at
   * all, nothing is left to measure.
   */
  public static evaluateProbes(data: {
    readings: Array<InstanceCapacityProbeReading> | null;
    hasGlobalProbes: boolean | null;
    wasNearLimit: boolean;
  }): InstanceCapacityResult {
    const base: InstanceCapacityResult = {
      check: InstanceCapacityCheck.ProbeBacklog,
      state: InstanceCapacityState.Unknown,
      setting: InstanceCapacitySetting.ProbeCapacity,
    };

    if (!data.readings) {
      return base;
    }

    if (data.readings.length === 0) {
      return {
        ...base,
        connectedProbes: 0,
        ...(data.hasGlobalProbes === false ? { isNotApplicable: true } : {}),
      };
    }

    const probes: Array<InstanceCapacityProbeDetail> = data.readings
      .filter((reading: InstanceCapacityProbeReading): boolean => {
        return (
          isFiniteNumber(reading.monitors) &&
          isFiniteNumber(reading.late) &&
          reading.monitors > 0 &&
          reading.late >= 0
        );
      })
      .map(
        (
          reading: InstanceCapacityProbeReading,
        ): InstanceCapacityProbeDetail => {
          const late: number = Math.min(reading.late, reading.monitors);

          return {
            probeId: reading.probeId,
            probeName: reading.probeName,
            monitors: reading.monitors,
            late: late,
            percent: (late / reading.monitors) * 100,
          };
        },
      );

    const connected: InstanceCapacityResult = {
      ...base,
      connectedProbes: data.readings.length,
    };

    // Connected probes that check no monitor have nothing to be late on.
    if (probes.length === 0) {
      return { ...connected, state: InstanceCapacityState.Healthy };
    }

    const furthestBehind: InstanceCapacityProbeDetail = probes.reduce(
      (
        worst: InstanceCapacityProbeDetail,
        probe: InstanceCapacityProbeDetail,
      ): InstanceCapacityProbeDetail => {
        if (probe.percent !== worst.percent) {
          return probe.percent > worst.percent ? probe : worst;
        }

        return probe.late > worst.late ? probe : worst;
      },
    );

    const nearLimit: Array<InstanceCapacityProbeDetail> = probes.filter(
      (probe: InstanceCapacityProbeDetail): boolean => {
        return InstanceCapacityUtil.isProbeNearLimit({
          probe: probe,
          wasNearLimit: data.wasNearLimit,
        });
      },
    );

    if (nearLimit.length === 0) {
      return {
        ...connected,
        state: InstanceCapacityState.Healthy,
        probe: furthestBehind,
      };
    }

    return {
      ...connected,
      state: InstanceCapacityState.NearLimit,
      // The probe that is near its limit, furthest behind first.
      probe: nearLimit.includes(furthestBehind)
        ? furthestBehind
        : nearLimit.reduce(
            (
              worst: InstanceCapacityProbeDetail,
              probe: InstanceCapacityProbeDetail,
            ): InstanceCapacityProbeDetail => {
              return probe.percent > worst.percent ? probe : worst;
            },
          ),
    };
  }

  /*
   * The share a result's instance health log records, as a percent: the
   * fullest Valkey, PostgreSQL's connections, ClickHouse's fullest disk,
   * the probe furthest behind. A queue's wait and a Valkey with no limit
   * have none.
   */
  public static getObservedPercent(
    result: InstanceCapacityResult,
  ): number | undefined {
    if (result.valkey && result.valkey.percent !== null) {
      return result.valkey.percent;
    }

    if (result.postgres) {
      return result.postgres.percent;
    }

    if (result.postgresDisk) {
      return result.postgresDisk.percent;
    }

    if (result.clickhouseDisk) {
      return result.clickhouseDisk.percent;
    }

    if (result.probe) {
      return result.probe.percent;
    }

    return undefined;
  }

  /*
   * The share a check is near its limit from, as a percent; none for a
   * queue, nor for PgBouncer's pools, judged by how long a client waits
   * (#12913). ClickHouse's disk: the threshold its result was judged by,
   * when it is handed one, else the default.
   */
  public static getNearLimitPercent(
    check: InstanceCapacityCheck,
    result?: InstanceCapacityResult | undefined,
  ): number | undefined {
    switch (check) {
      case InstanceCapacityCheck.ValkeyMemory:
        return VALKEY_MEMORY_NEAR_LIMIT_PERCENT;
      case InstanceCapacityCheck.PostgresConnections:
        return result?.setting === InstanceCapacitySetting.PgBouncerPools
          ? undefined
          : POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT;
      case InstanceCapacityCheck.PostgresDisk:
        return POSTGRES_DISK_NEAR_LIMIT_PERCENT;
      case InstanceCapacityCheck.ClickhouseDisk:
        return result?.nearLimitPercent ?? CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT;
      case InstanceCapacityCheck.ProbeBacklog:
        return PROBE_BACKLOG_NEAR_LIMIT_PERCENT;
      default:
        return undefined;
    }
  }

  /*
   * Whether a result near its limit is critical in its email's badge:
   * Valkey from VALKEY_MEMORY_CRITICAL_PERCENT, or already refusing bulk
   * telemetry, a queue whose oldest job waited QUEUE_BACKLOG_CRITICAL_MS
   * (#12768), PostgreSQL at POSTGRES_CONNECTIONS_CRITICAL_PERCENT (behind
   * PgBouncer, a client waiting PGBOUNCER_WAIT_CRITICAL_MS), and
   * ClickHouse's disk from CLICKHOUSE_DISK_CRITICAL_PERCENT
   * (getCriticalPercent).
   */
  public static isCritical(result: InstanceCapacityResult): boolean {
    if (result.state !== InstanceCapacityState.NearLimit) {
      return false;
    }

    if (result.clickhouseDisk) {
      // Or forecast to fill within CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS (#12799).
      const days: number | null = getInstanceCapacityForecastDays(
        result.clickhouseDisk.forecast,
      );

      return (
        result.clickhouseDisk.percent >=
          InstanceCapacityUtil.getCriticalPercent(
            InstanceCapacityUtil.getNearLimitPercent(result.check, result) ??
              CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
          ) ||
        (days !== null && days < CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS)
      );
    }

    // Where OneUptime Health calls it something to fix (#12768).
    if (result.valkey) {
      return isValkeyMemoryAtFixLine({
        usedBytes: result.valkey.usedBytes,
        maxBytes: result.valkey.maxBytes,
        telemetryRefusePercent: result.refusePercent || 0,
      });
    }

    // Waited as long as the QueueBacklog finding calls something to fix (#12768).
    if (result.queue) {
      return result.queue.oldestWaitingMs >= QUEUE_BACKLOG_CRITICAL_MS;
    }

    if (result.postgres) {
      return result.postgres.percent >= POSTGRES_CONNECTIONS_CRITICAL_PERCENT;
    }

    // Behind PgBouncer (#12913): once a client has waited ten seconds.
    if (result.pgbouncer) {
      return result.pgbouncer.maxWaitMs >= PGBOUNCER_WAIT_CRITICAL_MS;
    }

    if (result.postgresDisk) {
      return result.postgresDisk.percent >= POSTGRES_DISK_CRITICAL_PERCENT;
    }

    return false;
  }

  /*
   * What a result says, in `translator`'s language: the page hands it the
   * reader's, the job an English one. Every figure is written in the
   * translator's digits, a duration in its plural, a Valkey by its name.
   */
  public static getWords(
    result: InstanceCapacityResult,
    translator: Translator,
  ): InstanceCapacityWords {
    return {
      title: INSTANCE_CAPACITY_TITLES[result.check],
      state: INSTANCE_CAPACITY_STATES[result.state],
      measure: InstanceCapacityUtil.getMeasure(result, translator),
      limits: InstanceCapacityUtil.getLimits(result, translator),
      setting: InstanceCapacityUtil.getSetting(
        result.setting,
        translator,
        result.installKind,
        result.queueJobsRunBy,
      ),
      forecast: InstanceCapacityUtil.getForecastWords(result, translator),
    };
  }

  /*
   * When a result's limit runs out, in `translator`'s language (#12799):
   * in about so many days, and the day, at its rate; that it is at its
   * limit, or not growing; or that there is not enough history yet. Null
   * when the result carries no forecast.
   */
  public static getForecastWords(
    result: InstanceCapacityResult,
    translator: Translator,
  ): string | null {
    return InstanceCapacityUtil.getForecastSentence({
      forecast: result.clickhouseDisk?.forecast || result.forecast,
      // PostgreSQL's disk fills at so many bytes a day too (#12766).
      isDisk:
        result.check === InstanceCapacityCheck.ClickhouseDisk ||
        result.check === InstanceCapacityCheck.PostgresDisk,
      totalBytes:
        result.clickhouseDisk?.totalBytes ??
        result.postgresDisk?.totalBytes ??
        null,
      translator: translator,
    });
  }

  /*
   * A forecast as a sentence: a ClickHouse disk's in its own words - it
   * fills at so many bytes a day, or its telemetry stops growing where its
   * retention holds it - and any other limit's at its growth of the last
   * two weeks. Null for no forecast.
   */
  public static getForecastSentence(data: {
    forecast: InstanceCapacityForecast | null | undefined;
    isDisk: boolean;
    // The disk's size, which what it settles at is said against.
    totalBytes?: number | null | undefined;
    translator: Translator;
  }): string | null {
    const forecast: InstanceCapacityForecast | null | undefined = data.forecast;
    const translator: Translator = data.translator;
    const isDisk: boolean = data.isDisk;

    if (!forecast) {
      return null;
    }

    switch (forecast.state) {
      case "full":
        return translator.translateTemplate(
          isDisk
            ? INSTANCE_CAPACITY_FORECASTS.diskFull
            : INSTANCE_CAPACITY_FORECASTS.full,
        );
      case "not-growing":
        if (forecast.basis !== InstanceCapacityForecastBasis.Partitions) {
          return translator.translateTemplate(
            INSTANCE_CAPACITY_FORECASTS.notGrowing,
          );
        }

        if (
          typeof forecast.settlesAt === "number" &&
          typeof data.totalBytes === "number" &&
          forecast.settlesAt > 0 &&
          forecast.settlesAt < data.totalBytes
        ) {
          return translator.translateTemplate(
            INSTANCE_CAPACITY_FORECASTS.telemetrySettles,
            {
              settles: InstanceCapacityUtil.formatBytes(
                forecast.settlesAt,
                translator,
              ),
              total: InstanceCapacityUtil.formatBytes(
                data.totalBytes,
                translator,
              ),
            },
          );
        }

        return translator.translateTemplate(
          INSTANCE_CAPACITY_FORECASTS.telemetryNotGrowing,
        );
      case "not-enough-history":
        return translator.translateTemplate(
          INSTANCE_CAPACITY_FORECASTS.notEnoughHistory,
        );
      default:
        break;
    }

    const days: string = InstanceCapacityUtil.formatForecastDays(
      forecast.days,
      translator,
    );
    const date: string = OneUptimeDate.getDateAsLocalDayMonthYearString(
      forecast.fullAt ||
        new Date(
          OneUptimeDate.getCurrentDate().getTime() +
            forecast.days * 24 * 60 * 60 * 1000,
        ),
    );

    if (isDisk && forecast.perDay !== null && forecast.perDay > 0) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_FORECASTS.diskDays,
        {
          rate: InstanceCapacityUtil.formatBytes(forecast.perDay, translator),
          days: days,
          date: date,
        },
      );
    }

    return translator.translateTemplate(INSTANCE_CAPACITY_FORECASTS.days, {
      days: days,
      date: date,
    });
  }

  // Days as a forecast says them: "6 days", "1 day", "less than a day".
  public static formatForecastDays(
    days: number,
    translator: Translator,
  ): string {
    if (!Number.isFinite(days) || days < 1) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_FORECASTS.lessThanADay,
      );
    }

    const words: InstallationHealthPluralWords =
      INSTALLATION_HEALTH_BEHIND_BY.day;

    return translator.translatePlural(
      { one: words.one, other: words.other },
      Math.floor(days),
    );
  }

  /*
   * The late monitors at which a global probe is near its limit: its share
   * and its least count together (isProbeNearLimit), the limit its trend
   * is drawn against.
   */
  public static getProbeNearLimitLateMonitors(monitors: number): number {
    return Math.max(
      Math.ceil((monitors * PROBE_BACKLOG_NEAR_LIMIT_PERCENT) / 100),
      PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS,
    );
  }

  /*
   * What of its check a result describes, as its samples are kept
   * (InstanceCapacitySamples): the Valkey, the queue, the disk or the
   * probe it names, or PostgreSQL's connections. Null when it names none.
   */
  public static getScope(result: InstanceCapacityResult): string | null {
    if (result.valkey) {
      return result.valkey.instance;
    }

    if (result.queue) {
      return result.queue.queue;
    }

    if (result.postgres) {
      return POSTGRES_CONNECTIONS_SCOPE;
    }

    if (result.postgresDisk) {
      return POSTGRES_DISK_SCOPE;
    }

    if (result.clickhouseDisk) {
      return getClickhouseDiskScope(
        result.clickhouseDisk.host,
        result.clickhouseDisk.diskName,
      );
    }

    if (result.probe) {
      return result.probe.probeId;
    }

    return null;
  }

  /*
   * The value a result describes and its limit, in the unit its samples
   * keep: what its forecast runs from. Null when it names nothing.
   */
  public static getCurrentValue(
    result: InstanceCapacityResult,
  ): { value: number; limit: number | null } | null {
    if (result.valkey) {
      return {
        value: result.valkey.usedBytes,
        limit: result.valkey.maxBytes > 0 ? result.valkey.maxBytes : null,
      };
    }

    if (result.queue) {
      return {
        value: result.queue.oldestWaitingMs,
        limit: QUEUE_BACKLOG_NEAR_LIMIT_MS,
      };
    }

    if (result.postgres) {
      return { value: result.postgres.inUse, limit: result.postgres.max };
    }

    if (result.postgresDisk) {
      return {
        value: result.postgresDisk.usedBytes,
        limit: result.postgresDisk.totalBytes,
      };
    }

    if (result.clickhouseDisk) {
      return {
        value: result.clickhouseDisk.usedBytes,
        limit: result.clickhouseDisk.totalBytes,
      };
    }

    if (result.probe) {
      return {
        value: result.probe.late,
        limit: InstanceCapacityUtil.getProbeNearLimitLateMonitors(
          result.probe.monitors,
        ),
      };
    }

    return null;
  }

  // A share as the translator's language writes one: "72.4%", "72,4 %".
  public static formatPercent(
    percent: number,
    translator: Translator,
    decimals: number = 1,
  ): string {
    /*
     * Rounded down, so a figure is never shown at a limit it has not
     * reached: 69.96% reads 69.9%, not the 70% it is near the limit from.
     */
    const factor: number = Math.pow(10, decimals);

    return formatReaderFigure(Math.floor(percent * factor) / factor, {
      decimals: decimals,
      dropTrailingZeros: true,
      isPercent: true,
      language: translator.language,
    });
  }

  // A size as the doctor writes it, in the translator's digits: "3.2 GB".
  public static formatBytes(bytes: number, translator: Translator): string {
    return writeFigureInLanguage(
      InstallationHealthUtil.formatBytes(bytes),
      translator.language,
    );
  }

  /*
   * A wait in the largest whole unit that fits: "14 minutes", "3 hours".
   * Under a minute, in seconds ("30 seconds"), as a queue's own limit can
   * be (QUEUE_WAIT_LIMITS, #12931).
   */
  public static formatDuration(ms: number, translator: Translator): string {
    if (ms > 0 && ms < 60 * 1000) {
      return translator.translatePlural(
        { one: QUEUE_WAIT_SECONDS.one, other: QUEUE_WAIT_SECONDS.other },
        Math.max(1, Math.round(ms / 1000)),
      );
    }

    const amount: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
      Math.max(0, ms),
    );
    const words: InstallationHealthPluralWords =
      INSTALLATION_HEALTH_BEHIND_BY[amount.unit];

    // {{count}} in the translator's digits (translatePlural).
    return translator.translatePlural(
      { one: words.one, other: words.other },
      amount.count,
    );
  }

  private static getMeasure(
    result: InstanceCapacityResult,
    translator: Translator,
  ): string {
    if (result.valkey) {
      const instance: string = translator.translateTerm(
        INSTANCE_CAPACITY_VALKEY_NAMES[result.valkey.instance],
      );

      if (result.valkey.percent === null) {
        return translator.translateTemplate(
          INSTANCE_CAPACITY_MEASURES.valkeyNoLimit,
          {
            instance: instance,
            used: InstanceCapacityUtil.formatBytes(
              result.valkey.usedBytes,
              translator,
            ),
          },
        );
      }

      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.valkeyUsage,
        {
          instance: instance,
          percent: InstanceCapacityUtil.formatPercent(
            result.valkey.percent,
            translator,
          ),
          max: InstanceCapacityUtil.formatBytes(
            result.valkey.maxBytes,
            translator,
          ),
        },
      );
    }

    if (result.queue) {
      /*
       * A queue with a limit under a minute stays near it until its
       * oldest job waits less than that (#12931): say how long, then.
       */
      if (
        result.queue.oldestWaitingMs < QUEUE_WAIT_WORTH_SAYING_MS &&
        result.state !== InstanceCapacityState.NearLimit
      ) {
        return translator.translateTemplate(
          INSTANCE_CAPACITY_MEASURES.queueNoneWaiting,
        );
      }

      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.queueWaited,
        {
          queue: result.queue.queue,
          waited: InstanceCapacityUtil.formatDuration(
            result.queue.oldestWaitingMs,
            translator,
          ),
        },
      );
    }

    // Behind PgBouncer (#12913): its pools, in place of PostgreSQL's count.
    if (result.pgbouncer) {
      return InstanceCapacityUtil.getPgBouncerMeasure(
        result.pgbouncer,
        translator,
      );
    }

    if (result.postgres) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.postgresUsage,
        {
          percent: InstanceCapacityUtil.formatPercent(
            result.postgres.percent,
            translator,
          ),
          inUse: translator.formatNumber(result.postgres.inUse),
          max: translator.formatNumber(result.postgres.max),
        },
      );
    }

    if (result.postgresDisk) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.postgresDiskUsage,
        {
          percent: InstanceCapacityUtil.formatPercent(
            result.postgresDisk.percent,
            translator,
          ),
          used: InstanceCapacityUtil.formatBytes(
            result.postgresDisk.usedBytes,
            translator,
          ),
          total: InstanceCapacityUtil.formatBytes(
            result.postgresDisk.totalBytes,
            translator,
          ),
        },
      );
    }

    if (result.clickhouseDisk) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.clickhouseDiskUsage,
        {
          disk: result.clickhouseDisk.diskName,
          host: result.clickhouseDisk.host,
          percent: InstanceCapacityUtil.formatPercent(
            result.clickhouseDisk.percent,
            translator,
          ),
          used: InstanceCapacityUtil.formatBytes(
            result.clickhouseDisk.usedBytes,
            translator,
          ),
          total: InstanceCapacityUtil.formatBytes(
            result.clickhouseDisk.totalBytes,
            translator,
          ),
        },
      );
    }

    if (result.probe) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.probeLate,
        {
          probe: result.probe.probeName || result.probe.probeId,
          late: InstanceCapacityUtil.formatDuration(
            PROBE_MONITOR_LATE_AFTER_MS,
            translator,
          ),
          percent: InstanceCapacityUtil.formatPercent(
            result.probe.percent,
            translator,
          ),
          lateMonitors: translator.formatNumber(result.probe.late),
          monitors: translator.formatNumber(result.probe.monitors),
        },
      );
    }

    if (result.connectedProbes === 0) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.probeNoneConnected,
      );
    }

    if (
      result.check === InstanceCapacityCheck.ProbeBacklog &&
      result.state === InstanceCapacityState.Healthy
    ) {
      // Connected global probes, none of them with a monitor to check.
      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.probeNoMonitors,
      );
    }

    if (
      result.check === InstanceCapacityCheck.ValkeyMemory &&
      result.isNotApplicable
    ) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.valkeyNotUsed,
      );
    }

    // PostgreSQL's volume of a size the install does not tell (#12766).
    if (
      result.check === InstanceCapacityCheck.PostgresDisk &&
      result.isNotApplicable
    ) {
      return translator.translateTemplate(
        INSTANCE_CAPACITY_MEASURES.postgresDiskSizeNotTold,
      );
    }

    return translator.translateTemplate(INSTANCE_CAPACITY_MEASURES.unknown);
  }

  /*
   * PgBouncer's pools (#12913): whether clients wait in them for a
   * connection to PostgreSQL, the longest for how long, then what the pool
   * holds of what it may open, where both were read.
   */
  private static getPgBouncerMeasure(
    pgbouncer: InstanceCapacityPgBouncerReading,
    translator: Translator,
  ): string {
    const isWaiting: boolean = pgbouncer.clientsWaiting.some(
      (count: number): boolean => {
        return count > 0;
      },
    );
    const waiting: string =
      pgbouncer.maxWaitMs >= PGBOUNCER_WAIT_NEAR_LIMIT_MS
        ? translator.translateTemplate(
            INSTANCE_CAPACITY_MEASURES.pgbouncerWaiting,
            {
              waited: InstanceCapacityUtil.formatDuration(
                pgbouncer.maxWaitMs,
                translator,
              ),
            },
          )
        : translator.translateTemplate(
            isWaiting
              ? INSTANCE_CAPACITY_MEASURES.pgbouncerWaitingBriefly
              : INSTANCE_CAPACITY_MEASURES.pgbouncerNoneWaiting,
          );

    if (
      pgbouncer.serverConnections === null ||
      pgbouncer.poolSize === null ||
      pgbouncer.poolSize <= 0
    ) {
      return waiting;
    }

    const pool: string = translator.translateTemplate(
      INSTANCE_CAPACITY_MEASURES.pgbouncerPool,
      {
        inUse: translator.formatNumber(pgbouncer.serverConnections),
        poolSize: translator.formatNumber(pgbouncer.poolSize),
      },
    );

    return `${waiting} ${pool}`;
  }

  private static getLimits(
    result: InstanceCapacityResult,
    translator: Translator,
  ): Array<string> {
    const percent: (value: number) => string = (value: number): string => {
      return InstanceCapacityUtil.formatPercent(value, translator, 0);
    };

    switch (result.check) {
      case InstanceCapacityCheck.ValkeyMemory: {
        const limits: Array<string> = [
          translator.translateTemplate(INSTANCE_CAPACITY_LIMITS.nearLimit, {
            nearLimit: percent(VALKEY_MEMORY_NEAR_LIMIT_PERCENT),
            healthyBelow: percent(VALKEY_MEMORY_HEALTHY_BELOW_PERCENT),
          }),
        ];

        /*
         * Only where ingest refuses telemetry on the Valkey named, or on
         * Valkey at all when none is (evaluateValkey).
         */
        if (result.refusePercent && result.refusePercent > 0) {
          limits.push(
            translator.translateTemplate(
              INSTANCE_CAPACITY_LIMITS.valkeyRefuses,
              { refusePercent: percent(result.refusePercent) },
            ),
          );
        }

        // From the refusal, where that is lower (isCritical, #12768).
        limits.push(
          translator.translateTemplate(
            INSTANCE_CAPACITY_LIMITS.valkeyCritical,
            {
              critical: percent(
                result.refusePercent && result.refusePercent > 0
                  ? Math.min(
                      VALKEY_MEMORY_CRITICAL_PERCENT,
                      result.refusePercent,
                    )
                  : VALKEY_MEMORY_CRITICAL_PERCENT,
              ),
            },
          ),
        );

        return limits;
      }
      case InstanceCapacityCheck.QueueBacklog: {
        // The limit of the queue named: each has its own (#12931).
        const limit: QueueWaitLimit = result.queue
          ? getQueueWaitLimit(result.queue.queue)
          : QUEUE_WAIT_DEFAULT_LIMIT;

        return [
          translator.translateTemplate(INSTANCE_CAPACITY_LIMITS.nearLimit, {
            nearLimit: InstanceCapacityUtil.formatDuration(
              limit.nearLimitMs,
              translator,
            ),
            healthyBelow: InstanceCapacityUtil.formatDuration(
              limit.healthyBelowMs,
              translator,
            ),
          }),
          // Every queue's: where its finding is something to fix (#12768).
          translator.translateTemplate(INSTANCE_CAPACITY_LIMITS.queueCritical, {
            critical: InstanceCapacityUtil.formatDuration(
              QUEUE_BACKLOG_CRITICAL_MS,
              translator,
            ),
          }),
        ];
      }
      case InstanceCapacityCheck.PostgresConnections:
        // Behind PgBouncer (#12913): how long a client waits in its pool.
        if (result.setting === InstanceCapacitySetting.PgBouncerPools) {
          return [
            translator.translateTemplate(
              INSTANCE_CAPACITY_LIMITS.pgbouncerNearLimit,
              {
                nearLimit: InstanceCapacityUtil.formatDuration(
                  PGBOUNCER_WAIT_NEAR_LIMIT_MS,
                  translator,
                ),
              },
            ),
            translator.translateTemplate(
              INSTANCE_CAPACITY_LIMITS.pgbouncerCritical,
              {
                critical: InstanceCapacityUtil.formatDuration(
                  PGBOUNCER_WAIT_CRITICAL_MS,
                  translator,
                ),
              },
            ),
          ];
        }

        return [
          translator.translateTemplate(INSTANCE_CAPACITY_LIMITS.nearLimit, {
            nearLimit: percent(POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT),
            healthyBelow: percent(POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT),
          }),
          // Where the doctor and the alerts call it something to fix (#12768).
          translator.translateTemplate(
            INSTANCE_CAPACITY_LIMITS.postgresConnectionsCritical,
            { critical: percent(POSTGRES_CONNECTIONS_CRITICAL_PERCENT) },
          ),
        ];
      case InstanceCapacityCheck.PostgresDisk:
        return [
          translator.translateTemplate(INSTANCE_CAPACITY_LIMITS.nearLimit, {
            nearLimit: percent(POSTGRES_DISK_NEAR_LIMIT_PERCENT),
            healthyBelow: percent(POSTGRES_DISK_HEALTHY_BELOW_PERCENT),
          }),
          translator.translateTemplate(
            INSTANCE_CAPACITY_LIMITS.postgresDiskCritical,
            { critical: percent(POSTGRES_DISK_CRITICAL_PERCENT) },
          ),
        ];
      case InstanceCapacityCheck.ClickhouseDisk: {
        const nearLimit: number =
          InstanceCapacityUtil.getNearLimitPercent(result.check, result) ??
          CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT;

        return [
          translator.translateTemplate(INSTANCE_CAPACITY_LIMITS.nearLimit, {
            nearLimit: percent(nearLimit),
            healthyBelow: percent(
              InstanceCapacityUtil.getHealthyBelowPercent(nearLimit),
            ),
          }),
          translator.translateTemplate(
            INSTANCE_CAPACITY_LIMITS.clickhouseDiskCritical,
            {
              critical: percent(
                InstanceCapacityUtil.getCriticalPercent(nearLimit),
              ),
            },
          ),
          translator.translateTemplate(
            INSTANCE_CAPACITY_LIMITS.clickhouseDiskForecast,
            {
              nearDays: InstanceCapacityUtil.formatForecastDays(
                CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS,
                translator,
              ),
              criticalDays: InstanceCapacityUtil.formatForecastDays(
                CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS,
                translator,
              ),
            },
          ),
        ];
      }
      case InstanceCapacityCheck.ProbeBacklog:
        return [
          translator.translateTemplate(
            INSTANCE_CAPACITY_LIMITS.probeNearLimit,
            {
              nearLimit: percent(PROBE_BACKLOG_NEAR_LIMIT_PERCENT),
              minimum: translator.formatNumber(
                PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS,
              ),
              healthyBelow: percent(PROBE_BACKLOG_HEALTHY_BELOW_PERCENT),
            },
          ),
        ];
      default:
        return [];
    }
  }

  /*
   * A setting's sentence for the install named: its own on Docker Compose,
   * on Kubernetes and on the standalone quickstart (#13405), the one that
   * names both otherwise (#12793, #13030). The workers', when who runs the
   * jobs is known too, names only theirs (getQueueJobsSetting, #12931) -
   * in this install's words when known, or in both installs' words
   * otherwise (#13030).
   */
  public static getSettingSentence(
    setting: InstanceCapacitySetting,
    installKind?: ServerInstallKind | undefined,
    queueJobsRunBy?: QueueJobsRunBy | undefined,
  ): InstanceCapacitySettingSentence {
    const settings: (typeof INSTANCE_CAPACITY_SETTINGS)[InstanceCapacitySetting] =
      INSTANCE_CAPACITY_SETTINGS[setting];

    if (setting === InstanceCapacitySetting.Workers && queueJobsRunBy) {
      const queueJobs: QueueJobsSetting | null = getQueueJobsSetting({
        installKind: installKind,
        runBy: queueJobsRunBy,
      });

      if (queueJobs) {
        return queueJobs;
      }

      return INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH[queueJobsRunBy];
    }

    return installKind === ServerInstallKind.DockerCompose ||
      installKind === ServerInstallKind.Kubernetes ||
      installKind === ServerInstallKind.DockerComposeQuickstart
      ? settings.on[installKind]
      : { template: settings.template, slots: settings.slots };
  }

  private static getSetting(
    setting: InstanceCapacitySetting,
    translator: Translator,
    installKind?: ServerInstallKind | undefined,
    queueJobsRunBy?: QueueJobsRunBy | undefined,
  ): InstanceCapacitySettingWords {
    const words: InstanceCapacitySettingSentence =
      InstanceCapacityUtil.getSettingSentence(
        setting,
        installKind,
        queueJobsRunBy,
      );

    return {
      template: words.template,
      values:
        setting === InstanceCapacitySetting.ValkeyMemory
          ? {
              share: InstanceCapacityUtil.formatPercent(
                VALKEY_MAXMEMORY_SHARE_OF_LIMIT_PERCENT,
                translator,
                0,
              ),
              persistenceShare: InstanceCapacityUtil.formatPercent(
                VALKEY_MAXMEMORY_SHARE_WITH_PERSISTENCE_PERCENT,
                translator,
                0,
              ),
            }
          : {},
      slots: { ...words.slots },
    };
  }

  private static fullestValkey(
    details: Array<InstanceCapacityValkeyDetail>,
  ): InstanceCapacityValkeyDetail | undefined {
    if (details.length === 0) {
      return undefined;
    }

    return details.reduce(
      (
        fullest: InstanceCapacityValkeyDetail,
        detail: InstanceCapacityValkeyDetail,
      ): InstanceCapacityValkeyDetail => {
        return (detail.percent ?? -1) > (fullest.percent ?? -1)
          ? detail
          : fullest;
      },
    );
  }

  // The API's answer, read strictly: anything it cannot read is left out.
  public static parseAnswer(value: unknown): InstanceCapacityAnswer | null {
    if (!isObject(value) || !Array.isArray(value["results"])) {
      return null;
    }

    const results: Array<InstanceCapacityResult> = [];

    for (const item of value["results"] as Array<unknown>) {
      const result: InstanceCapacityResult | null =
        InstanceCapacityUtil.parseResult(item);

      if (result) {
        results.push(result);
      }
    }

    return {
      results: results,
      checkedAt: readText(value["checkedAt"]) || "",
    };
  }

  public static parseResult(value: unknown): InstanceCapacityResult | null {
    if (
      !isObject(value) ||
      !isOneOf(
        InstanceCapacityCheck as unknown as Record<
          string,
          InstanceCapacityCheck
        >,
        value["check"],
      ) ||
      !isOneOf(
        InstanceCapacityState as unknown as Record<
          string,
          InstanceCapacityState
        >,
        value["state"],
      ) ||
      !isOneOf(
        InstanceCapacitySetting as unknown as Record<
          string,
          InstanceCapacitySetting
        >,
        value["setting"],
      )
    ) {
      return null;
    }

    const result: InstanceCapacityResult = {
      check: value["check"] as InstanceCapacityCheck,
      state: value["state"] as InstanceCapacityState,
      setting: value["setting"] as InstanceCapacitySetting,
    };

    if (value["isNotApplicable"] === true) {
      result.isNotApplicable = true;
    }

    const installKind: ServerInstallKind | undefined = readServerInstallKind(
      value["installKind"],
    );

    if (installKind) {
      result.installKind = installKind;
    }

    const queueJobsRunBy: QueueJobsRunBy | undefined = readQueueJobsRunByValue(
      value["queueJobsRunBy"],
    );

    if (queueJobsRunBy) {
      result.queueJobsRunBy = queueJobsRunBy;
    }

    const refusePercent: number | null = readCount(value["refusePercent"]);

    if (refusePercent !== null) {
      result.refusePercent = refusePercent;
    }

    const connectedProbes: number | null = readCount(value["connectedProbes"]);

    if (connectedProbes !== null) {
      result.connectedProbes = connectedProbes;
    }

    const valkey: unknown = value["valkey"];

    if (
      isObject(valkey) &&
      isOneOf(
        InstanceCapacityValkey as unknown as Record<
          string,
          InstanceCapacityValkey
        >,
        valkey["instance"],
      )
    ) {
      const usedBytes: number | null = readCount(valkey["usedBytes"]);
      const maxBytes: number | null = readCount(valkey["maxBytes"]);

      if (usedBytes !== null && maxBytes !== null) {
        result.valkey = {
          instance: valkey["instance"] as InstanceCapacityValkey,
          usedBytes: usedBytes,
          maxBytes: maxBytes,
          percent: maxBytes > 0 ? (usedBytes / maxBytes) * 100 : null,
        };
      }
    }

    const queue: unknown = value["queue"];

    if (isObject(queue)) {
      const name: string | null = readText(queue["queue"]);
      const oldestWaitingMs: number | null = readCount(
        queue["oldestWaitingMs"],
      );

      if (name && oldestWaitingMs !== null) {
        result.queue = { queue: name, oldestWaitingMs: oldestWaitingMs };
      }
    }

    const postgres: unknown = value["postgres"];

    if (isObject(postgres)) {
      const inUse: number | null = readCount(postgres["inUse"]);
      const max: number | null = readCount(postgres["max"]);

      if (inUse !== null && max !== null && max > 0) {
        result.postgres = {
          inUse: inUse,
          max: max,
          percent: (inUse / max) * 100,
        };
      }
    }

    // Behind PgBouncer (#12913).
    const pgbouncer: unknown = value["pgbouncer"];

    if (isObject(pgbouncer) && Array.isArray(pgbouncer["clientsWaiting"])) {
      const clientsWaiting: Array<number | null> = (
        pgbouncer["clientsWaiting"] as Array<unknown>
      ).map((count: unknown): number | null => {
        return readCount(count);
      });
      const maxWaitMs: number | null = readCount(pgbouncer["maxWaitMs"]);

      if (
        clientsWaiting.length > 0 &&
        clientsWaiting.every((count: number | null): boolean => {
          return count !== null;
        }) &&
        maxWaitMs !== null
      ) {
        result.pgbouncer = {
          clientsWaiting: clientsWaiting as Array<number>,
          maxWaitMs: maxWaitMs,
          serverConnections: readCount(pgbouncer["serverConnections"]),
          poolSize: readCount(pgbouncer["poolSize"]),
        };
      }
    }

    const postgresDisk: unknown = value["postgresDisk"];

    if (isObject(postgresDisk)) {
      const usedBytes: number | null = readCount(postgresDisk["usedBytes"]);
      const totalBytes: number | null = readCount(postgresDisk["totalBytes"]);

      if (usedBytes !== null && totalBytes !== null && totalBytes > 0) {
        const used: number = Math.min(usedBytes, totalBytes);

        result.postgresDisk = {
          usedBytes: used,
          totalBytes: totalBytes,
          percent: (used / totalBytes) * 100,
        };
      }
    }

    const nearLimitPercent: number | null = readCount(
      value["nearLimitPercent"],
    );

    if (
      nearLimitPercent !== null &&
      nearLimitPercent >= 1 &&
      nearLimitPercent <= 100
    ) {
      result.nearLimitPercent = nearLimitPercent;
    }

    const clickhouseDisk: unknown = value["clickhouseDisk"];

    if (isObject(clickhouseDisk)) {
      const usedBytes: number | null = readCount(clickhouseDisk["usedBytes"]);
      const totalBytes: number | null = readCount(clickhouseDisk["totalBytes"]);

      if (usedBytes !== null && totalBytes !== null && totalBytes > 0) {
        const used: number = Math.min(usedBytes, totalBytes);
        const diskForecast: InstanceCapacityForecast | null =
          parseInstanceCapacityForecast(clickhouseDisk["forecast"]);

        result.clickhouseDisk = {
          host: readText(clickhouseDisk["host"]) || "",
          diskName: readText(clickhouseDisk["diskName"]) || "",
          usedBytes: used,
          totalBytes: totalBytes,
          percent: (used / totalBytes) * 100,
          ...(diskForecast ? { forecast: diskForecast } : {}),
        };
      }
    }

    // When it reaches its limit, and its last 30 days (#12799).
    const forecast: InstanceCapacityForecast | null =
      parseInstanceCapacityForecast(value["forecast"]);

    if (forecast) {
      result.forecast = forecast;
    }

    const trend: Array<InstanceCapacityTrendPoint> | null =
      parseInstanceCapacityTrend(value["trend"]);

    if (trend) {
      result.trend = trend;
    }

    const probe: unknown = value["probe"];

    if (isObject(probe)) {
      const probeId: string | null = readText(probe["probeId"]);
      const monitors: number | null = readCount(probe["monitors"]);
      const late: number | null = readCount(probe["late"]);

      if (probeId && monitors !== null && monitors > 0 && late !== null) {
        const lateMonitors: number = Math.min(late, monitors);

        result.probe = {
          probeId: probeId,
          probeName: readText(probe["probeName"]) || "",
          monitors: monitors,
          late: lateMonitors,
          percent: (lateMonitors / monitors) * 100,
        };
      }
    }

    return result;
  }
}
