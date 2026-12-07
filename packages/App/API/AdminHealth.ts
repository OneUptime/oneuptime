import os from "os";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance, {
  PostgresReadReplicaFallbackStats,
  PostgresReadReplicaStatus,
  PostgresSessionDiagnostics,
} from "Common/Server/Infrastructure/PostgresDatabase";
import ReadReplicaRouting, {
  ReadReplicaRoutingStats,
} from "Common/Server/Infrastructure/Postgres/ReadReplicaRouting";
import {
  AppVersion,
  ClickhouseDatabase as ClickhouseDatabaseName,
  DatabaseRejectUnauthorized,
  DisableUpdateCheck,
  EnvironmentConfigWarning,
  getEnvironmentConfigWarnings,
  GitSha,
  Host,
  HttpProtocol,
  IsBillingEnabled,
  IsDevelopment,
  IsEncryptionSecretInsecure,
  IsTest,
  ShouldDatabaseSslEnable,
  UpdateChannel,
} from "Common/Server/EnvironmentConfig";
import ReleaseChannelUtil, {
  ReleaseChannel,
} from "Common/Types/UpdateCheck/ReleaseChannel";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import EnterpriseFeature from "Common/Server/Enterprise/EnterpriseFeature";
import { EnterpriseLicenseSnapshot } from "Common/Server/Enterprise/EnterpriseLicenseSnapshot";
import SchemaMigrationList from "Common/Server/Infrastructure/Postgres/SchemaMigrationList";
import {
  getSharedVisitorAddresses,
  SharedVisitorAddress,
  SharedVisitorAddressesReport,
} from "Common/Server/Utils/InstanceHealth/SharedVisitorAddresses";
import {
  getQueueRedisInfoSnapshot,
  getRedisInfoSnapshot,
  parseRedisInfo,
} from "Common/Server/Utils/InstanceHealth/RedisHealth";
import {
  addValkeyCounterWindow,
  ValkeyInfoReading,
  ValkeyInstance,
} from "Common/Server/Utils/InstanceHealth/ValkeyCounterHistory";
import OwnCheckRuns from "Common/Server/Utils/InstanceHealth/OwnCheckRuns";
import { readBootWarningFacts } from "Common/Server/Utils/InstanceHealth/BootWarningFacts";
import { readChartFindings } from "Common/Server/Utils/InstanceHealth/ChartFindings";
import {
  DATA_MIGRATED_BY_FIELD,
  MigratedBy,
  MigrationsAhead,
  SCHEMA_MIGRATIONS_AHEAD_FIELD,
  getMigrationsAhead,
  readMigratedByAhead,
  readSchemaMigrationsAhead,
} from "Common/Server/Utils/InstanceHealth/MigrationsAhead";
import {
  getScheduledJobsAnswer,
  readScheduledJobsVerdict,
} from "./AdminHealthScheduledJobs";
import { InstallationHealthScheduledJobs } from "Common/Types/InstallationHealth/ScheduledJobsHealth";
import { getJobFailuresAnswer } from "./AdminHealthJobFailures";
import {
  getDeliveryAnswer,
  getDeliveryBundle,
  readDeliveryFacts,
} from "./AdminHealthDelivery";
import {
  NotificationDeliveryBundle,
  NotificationDeliveryFacts,
} from "Common/Types/NotificationDelivery/NotificationDeliveryLedger";
import QueueJobFailuresHealthUtil from "Common/Types/InstallationHealth/QueueJobFailuresHealth";
import { answerFailedJobsAction } from "./AdminHealthFailedJobs";
import {
  answerInstallationHealthAction,
  withInstallationHealthActions,
} from "./AdminHealthActions";
import { QueueFailedJobsAction } from "Common/Types/InstallationHealth/QueueFailedJobsHealth";
import { readQueueWorkersContext } from "Common/Server/Utils/InstanceHealth/QueueWorkersContext";
import SelfHeartbeat from "Common/Server/Utils/InstanceHealth/SelfHeartbeat";
import HostChecksStore from "Common/Server/Utils/InstanceHealth/HostChecksStore";
import { answerHostChecks } from "./AdminHealthHostChecks";
import ProcessRegistry from "Common/Server/Utils/InstanceHealth/ProcessRegistry";
import ProcessHealthUtil, {
  ProcessFleet,
  ProcessRunning,
} from "Common/Types/InstallationHealth/ProcessHealth";
import {
  ComponentDatastoreVersion,
  ComponentProbeReplicaVersion,
  ComponentProbeVersion,
  ComponentProcessVersion,
  ComponentRunnerVersion,
  InstallationVersions,
} from "Common/Types/InstallationHealth/ComponentVersions";
import InstallationFleetUtil, {
  FleetGlobalProbe,
  FleetGlobalRunner,
  InstallationFleet,
} from "Common/Types/InstallationHealth/InstallationFleet";
import RunnerService from "Common/Server/Services/RunnerService";
import Runner, {
  RunnerConnectionStatus,
} from "Common/Models/DatabaseModels/Runner";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import ProbeReportedVersionUtil from "Common/Types/Probe/ProbeReportedVersion";
/*
 * Aliased: this file's own readDatastoreVersions reads the versions
 * OneUptime Health > Versions shows (#12772), and this one the versions its
 * datastore version findings judge (#12893).
 */
import {
  DatastoresAnswering,
  readDatastoreVersions as readHealthDatastoreVersions,
} from "Common/Server/Utils/InstanceHealth/DatastoreVersions";
import { InstallationHealthDatastoreVersions } from "Common/Types/InstallationHealth/DatastoreVersionHealth";
import {
  InstallationHealthOwnChecks,
  InstallationHealthQueue,
  InstallationHealthQueueWorkers,
} from "Common/Types/InstallationHealth/QueueWorkersHealth";
import { InstallationHealthSelfHeartbeat } from "Common/Types/InstallationHealth/SelfHeartbeatHealth";
import HostChecksUtil, {
  HostChecksFact,
} from "Common/Types/InstallationHealth/HostChecks";
import UpdateAvailableHealthUtil, {
  InstallationHealthUpdate,
} from "Common/Types/InstallationHealth/UpdateAvailableHealth";
import SecurityAdvisoryMatcher from "Common/Utils/SecurityAdvisoryMatcher";
import UpgradeHealthUtil, {
  InstallationHealthUpgrade,
} from "Common/Types/InstallationHealth/UpgradeHealth";
import MigrationRunReader from "Common/Server/Utils/Database/MigrationRunReader";
import { MigrationRunSnapshot } from "Common/Types/Database/MigrationRun";
import ClickhouseSchemaSyncLog from "Common/Server/Utils/Database/ClickhouseSchemaSyncLog";
import { ClickhouseSchemaSyncSnapshot } from "Common/Types/Database/ClickhouseSchemaSync";
import MigrationStepsHealthUtil, {
  InstallationHealthClickhouseSchema,
  InstallationHealthStartupMigrationFailure,
} from "Common/Types/InstallationHealth/MigrationStepsHealth";
import TelemetryInsertBackpressure from "Common/Server/Utils/Telemetry/TelemetryInsertBackpressure";
import TelemetryInsertRefusals from "Common/Server/Utils/Telemetry/TelemetryInsertRefusals";
import { ClickhouseInsertRefusal } from "Common/Types/AnalyticsDatabase/ClickhouseReplicationHealth";
import ProbeReplicaDiagnosticsStore, {
  FleetProbeDescriptor,
} from "Common/Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import GreenlockUtil, {
  TlsCertificateDiagnosticItem,
  TlsCertificateExpirySummary,
  TlsCertificateNotIssuedItem,
} from "Common/Server/Utils/Greenlock/Greenlock";
import ServedCertificate from "Common/Server/Utils/InstanceHealth/ServedCertificate";
import { ServedCertificateFact } from "Common/Types/InstallationHealth/ServedCertificate";
import UploadedCertificateExpiry, {
  UploadedCertificateOfDomain,
  UploadedCertificatesOfProject,
} from "Common/Server/Utils/CustomDomain/UploadedCertificateExpiry";
import ServerSendingStatus, {
  ServerExtendedChannelHealthStatus,
} from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import CustomChannelHealthReader from "Common/Server/Utils/Notification/CustomChannelHealthReader";
import { CustomChannelHealthFact } from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import ProbeService from "Common/Server/Services/ProbeService";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import DataMigrationsList from "../FeatureSet/Workers/DataMigrations/Index";
import { getInstanceCapacityAnswer } from "Common/Server/Utils/InstanceHealth/InstanceCapacityReader";
import { InstanceCapacityAnswer } from "Common/Types/InstanceCapacity/InstanceCapacity";
import { getCapacityPlan } from "Common/Server/Utils/InstanceHealth/CapacityPlanReader";
import { CapacityPlan } from "Common/Types/Capacity/CapacityPlan";
import {
  CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT_MS,
  ClickhouseDiskOutlook,
  readClickhouseDiskOutlooks,
} from "Common/Server/Utils/InstanceHealth/ClickhouseDiskForecasts";
import { getClickhouseDiskScope } from "Common/Types/InstanceCapacity/InstanceCapacityForecast";
import { readReceivingHistory } from "Common/Server/Utils/InstanceHealth/ReceivingHistory";
import ReceivingHistoryUtil, {
  RECEIVING_FINDING_DAYS,
  RECEIVING_HISTORY_BUNDLE_DAYS,
  RECEIVING_HISTORY_CARD_DAYS,
  ReceivingHistory,
} from "Common/Types/InstallationHealth/ReceivingHistory";
import { readTelemetryIngestRefusals } from "Common/Server/Utils/InstanceHealth/TelemetryIngestRefusalsReader";
import { TelemetryIngestRefusals } from "Common/Types/Telemetry/TelemetryIngestRefusals";
import PostgresDiskFullWrites from "Common/Server/Utils/InstanceHealth/PostgresDiskFullWrites";
import { InstallationHealthPostgresDiskFullWrite } from "Common/Types/InstallationHealth/PostgresDisk";
import { readClockReadings } from "Common/Server/Utils/InstanceHealth/ClockReadings";
import {
  ClockReading,
  ClockSource,
} from "Common/Types/InstallationHealth/ClockSkew";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import ProcessFaults from "Common/Server/Utils/ProcessFaults";
import Response from "Common/Server/Utils/Response";
import {
  SECRET_SETTING_NAME_EXCEPTIONS,
  SECRET_SETTING_NAME_PATTERN,
} from "Common/Server/Utils/SecretPatterns";
import OneUptimeDate from "Common/Types/Date";
import PaymentRequiredException from "Common/Types/Exception/PaymentRequiredException";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import InstanceEncryptionKeyCheckService from "Common/Server/Services/InstanceEncryptionKeyCheckService";
import EncryptionKeyCheck from "Common/Server/Utils/EncryptionKeyCheck";
import InstanceHealthLog from "Common/Models/DatabaseModels/InstanceHealthLog";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Redis from "Common/Server/Infrastructure/Redis";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import {
  ClickhouseAnsweringDiskSnapshots,
  getClickhouseDiskSnapshotsOfAnsweringReplicas,
} from "Common/Server/Utils/AnalyticsDatabase/ClickhouseCapacity";
import InstallationHealthReads, {
  InstallationHealthDatastore,
} from "./AdminHealthReads";
import InstallationHealthDatastoreErrors, {
  DEFAULT_DATASTORE_ERROR_READERS,
  InstallationHealthDatastoreErrorReaders,
} from "./AdminHealthDatastoreErrors";
import { PostgresQuery } from "Common/Server/Utils/InstanceHealth/PostgresReadings";
import { shouldWaitForAsyncInsert } from "Common/Server/Services/AnalyticsDatabaseService";
import CustomDomainServerReadiness from "Common/Server/Utils/CustomDomain/CustomDomainServerReadiness";
import { getInstallationHealthAnswerForReader } from "Common/Server/Utils/InstanceHealth/StoredInstallationHealthAnswer";
import { readInstallationHealthHistory } from "Common/Server/Utils/InstanceHealth/InstallationHealthHistory";
import {
  InstallationHealthHistoryAnswer,
  INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import ServerSetupChecklist from "Common/Server/Utils/ServerSetup/ServerSetupChecklist";
import { getServerInstallKind } from "Common/Server/Utils/ServerSetup/ServerInstallKind";
import { getMigrateJob } from "Common/Server/Utils/ServerSetup/MigrateJob";
import { readQueueWaits } from "Common/Server/Utils/InstanceHealth/InstanceCapacity";
import { readQueueJobsRunBy } from "Common/Types/InstanceCapacity/QueueWait";
import { readTelemetryBodyLifetimeSeconds } from "Common/Types/InstanceHealth/HealthThresholds";
import { isPostgresBehindPgBouncer } from "Common/Types/InstanceCapacity/PgBouncerPools";
import { QueueWaitReading } from "Common/Types/InstallationHealth/QueueBacklog";
import OpenedAddressUtil, {
  InstallationHealthAddressMismatch,
} from "Common/Types/InstallationHealth/OpenedAddress";
import Protocol from "Common/Types/API/Protocol";
import BackupScriptRuns from "Common/Server/Utils/ServerSetup/BackupScriptRuns";
import EnterpriseBackupSchedule from "Common/Server/Utils/Backup/EnterpriseBackupSchedule";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";
import { ServerProductsAnswer } from "Common/Types/Product/ServerProductsAnswer";
import {
  BackupScriptCheckIn,
  BackupScriptRun,
  readBackupScriptCheckIn,
} from "Common/Types/Backup/BackupScriptRun";
import BadDataException from "Common/Types/Exception/BadDataException";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import VersionUtil from "Common/Utils/VersionUtil";
import InstallationHealthUtil, {
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthClickhouseSnapshot,
  InstallationHealthEnterpriseLicense,
  InstallationHealthExtendedSendingChannel,
  InstallationHealthFacts,
  InstallationHealthGlobalProbeReleases,
  InstallationHealthPostgresSnapshot,
  InstallationHealthProbeBehind,
  InstallationHealthRuntimeConfig,
  InstallationHealthSharedVisitorAddress,
  InstallationHealthTlsCertificateIssue,
  InstallationHealthUploadedCertificates,
  UPLOADED_CERTIFICATE_ADMIN_WARNING_DAYS,
  InstallationHealthValkeySnapshot,
} from "Common/Types/InstallationHealth/InstallationHealth";
import InstallationHealthSetupReason from "Common/Types/InstallationHealth/InstallationHealthSetupReason";
import GlobalProbesBehind from "Common/Server/Utils/Probe/GlobalProbesBehind";
import GlobalProbesDisconnectedReader from "Common/Server/Utils/Probe/GlobalProbesDisconnectedReader";
import ProbeSchedulingFleetMetrics from "Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import GlobalRunnerHeartbeatsReader from "Common/Server/Utils/Runner/GlobalRunnerHeartbeatsReader";
import { GlobalRunnerHeartbeats } from "Common/Types/Runner/GlobalRunnerHeartbeats";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeReplicaDiagnostics,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";
import { getProbeReplicasAnswer } from "Common/Types/InstallationHealth/ProbeReplicas";
import { ProbeWorkRefusals } from "Common/Types/Probe/ProbeWorkRefusals";
import { GlobalProbesDisconnected } from "Common/Types/Probe/GlobalProbesDisconnected";
import RealtimeConnectionErrors from "Common/Server/Utils/Realtime/RealtimeConnectionErrors";
import { RealtimeConnectionErrorCounts } from "Common/Types/Realtime/RealtimeConnectionErrors";
import RealtimeTransports from "Common/Server/Utils/Realtime/RealtimeTransports";
import { RealtimeTransportCounts } from "Common/Types/Realtime/RealtimeTransports";
import NetworkCheckStore from "Common/Server/Utils/Network/NetworkCheckStore";
import AddressCheckStore from "Common/Server/Utils/Network/AddressCheckStore";
import { AddressCheckResult } from "Common/Types/InstallationHealth/AddressCheck";
import { NetworkCheckResult } from "Common/Types/InstallationHealth/NetworkCheck";
import OutboundProxySummary from "Common/Server/Utils/OutboundProxySummary";
import TrustedCaCertificates from "Common/Server/Utils/TrustedCaCertificates";
import {
  DEFAULT_FLEET_LOG_QUERY,
  FleetLogQuery,
  readFleetLogQuery,
  SUPPORT_BUNDLE_LOG_LINES_PER_ROLE,
} from "Common/Types/Fleet/FleetLog";
import { readTwilioCallbacks } from "Common/Server/Utils/TwilioCallbackHealthReader";
import {
  InstallationHealthTwilioCallbacks,
  TwilioCallbackKindReading,
} from "Common/Types/InstallationHealth/TwilioCallbacks";
import {
  answerNetworkCheck,
  NetworkPageReaders,
  readNetworkPage,
} from "./AdminHealthNetwork";
import { answerAddressCheck } from "./AdminHealthAddress";
import CustomDomainCounts from "Common/Server/Utils/CustomDomain/CustomDomainCounts";
import NetworkPageUtil, {
  NetworkPageAnswer,
  NetworkPageCustomDomainCertificates,
  NetworkPageCustomDomainCounts,
  NetworkPageVisitors,
} from "Common/Types/InstallationHealth/NetworkPage";
// Every setting, with the value it runs with and where that comes from (#12879).
import { getSupportBundleSettings } from "Common/Server/Config/EffectiveSettings";
import { getFleetProcesses } from "./AdminHealthProcesses";
import { getSupportBundleHistory } from "./SupportBundleHistory";
// The Admin Dashboard's settings, as switches, kinds and numbers (#12796).
import { getSupportBundleSettings as getAdminDashboardSettings } from "./SupportBundleSettings";
import { sendSupportBundle } from "./SupportBundleResponse";
import { ServerSetupChecklistAnswer } from "Common/Types/ServerSetup/ServerSetupChecklist";
import {
  ClickhouseDoctorHealthSnapshot,
  ClickhouseJsonResult,
  getApplicationLogs,
  getClickhouseDiagnostics,
  getClickhouseDoctorHealth,
  getClickhouseStats,
  getClickhouseTelemetryIngestion,
  getDiagnosticLogs,
  getPostgresClusterHealth,
  getPostgresDiagnostics,
  getPostgresDoctorHealth,
  getPostgresStats,
  getQueueDiagnostics,
  getQueueRedisStats,
  getQueueStats,
  getRedisStats,
  PostgresDoctorHealthSnapshot,
  redactDdlSecrets,
  scrubSecretsFromText,
  SUPPORT_QUEUE_NAMES,
  toIsoOrNull,
  toNumberOrNull,
} from "./AdminHealthProbes";
import { getClickhouseMutations } from "./AdminHealthClickhouseMutations";
import { getPostgresLockWaits } from "./AdminHealthPostgresLockWaits";
import { getQueueFailures } from "./AdminHealthQueueFailures";

/*
 * The OneUptime Health API that ships with every edition: ClickHouse
 * capacity, the instance health log, migration status and the support
 * bundle, plus 402 fallbacks for the paths the Enterprise Edition module
 * serves (the live dashboards and the query console). The probes these
 * routes share with the enterprise dashboards live in ./AdminHealthProbes.ts.
 */
const router: ExpressRouter = Express.getRouter();

/*
 * Mask the contents of quoted string literals in a Postgres column default
 * (e.g. DEFAULT 'some-literal'). This keeps the useful structural signal — that
 * a column has a default, and whether it is a function or a constant — while
 * guaranteeing a literal default value can never leak a secret.
 */
function redactDefaultExpression(value: string | null): string | null {
  if (value === null || value === undefined) {
    return value;
  }

  return String(value).replace(/'(?:[^']|'')*'/g, "'***'");
}

/*
 * Migration-name timestamps are the trailing epoch in the class name
 * (e.g. "AddArchiveToResources1782600000000"). TypeORM sorts and stores
 * migrations by this value, so it is also how we identify the newest one.
 */
function parseMigrationTimestamp(name: string): number | null {
  const match: RegExpMatchArray | null = name.match(/(\d{10,})$/);
  return match ? toNumberOrNull(match[1]) : null;
}

/*
 * De-duplicate migration names while preserving first-seen order. Both runners
 * key applied migrations by NAME, so a name that appears twice in a build (e.g.
 * a copy-paste mistake in a migration's super(name) call) is a single tracked
 * unit — counting it twice would make a fully-migrated instance look behind.
 */
function distinctNames(names: Array<string>): Array<string> {
  return Array.from(new Set(names));
}

// An executed row of DataMigrations, as the status card reads it.
export interface AppliedDataMigrationRow {
  name: string;
  executedAt: string | null;
}

/*
 * The build's own data migrations among the executed rows of DataMigrations:
 * how many are applied, which are pending (in run order) and the latest one
 * run. Only names the build ships count. Other rows - a migration a later
 * build renamed, or a job's done marker such as
 * ClearStoredLogScreenshots:<table> (StoredLogScreenshots, issue #6942) -
 * are no migration of this build, so they never make the server look ahead
 * of what it ships, nor stand in for the latest migration.
 */
export function readAppliedDataMigrations(data: {
  definedNames: Array<string>;
  rows: Array<AppliedDataMigrationRow>;
}): {
  totalApplied: number;
  pending: Array<string>;
  lastExecuted: AppliedDataMigrationRow | null;
} {
  const defined: Set<string> = new Set(data.definedNames);

  const applied: Array<AppliedDataMigrationRow> = data.rows.filter(
    (row: AppliedDataMigrationRow): boolean => {
      return defined.has(row.name);
    },
  );

  const appliedNames: Set<string> = new Set(
    applied.map((row: AppliedDataMigrationRow): string => {
      return row.name;
    }),
  );

  // Keep run order so the first pending migration is the one blocking the chain.
  const pending: Array<string> = data.definedNames.filter(
    (name: string): boolean => {
      return !appliedNames.has(name);
    },
  );

  // Most-recently executed migration (executedAt may be null on very old rows).
  const lastExecuted: AppliedDataMigrationRow | null =
    applied
      .filter((row: AppliedDataMigrationRow): boolean => {
        return Boolean(row.executedAt);
      })
      .sort(
        (a: AppliedDataMigrationRow, b: AppliedDataMigrationRow): number => {
          return (
            new Date(a.executedAt as string).getTime() -
            new Date(b.executedAt as string).getTime()
          );
        },
      )
      .pop() || null;

  return {
    totalApplied: appliedNames.size,
    pending: pending,
    lastExecuted: lastExecuted,
  };
}

// Most-recent failed attempts we surface per migration runner.
const MAX_MIGRATION_FAILURES: number = 25;

/*
 * Read the persisted failed-migration attempts for one runner
 * ("PostgresSchema" or "DataMigration"). This is what lets the status card
 * answer WHY a migration is pending — the error and when it last ran — instead
 * of only that it is behind. The table is written by the migration runners
 * (see Common/Server/Utils/Database/MigrationFailureLog). Guarded: on an
 * instance whose schema predates the MigrationFailure table (its own migration
 * still pending) the query throws and we simply report no failures. Error text
 * is re-scrubbed here with the fuller support-bundle scrubber even though it is
 * masked at write time.
 */
async function getMigrationFailures(
  dataSource: NonNullable<ReturnType<typeof PostgresAppInstance.getDataSource>>,
  migrationType: string,
): Promise<JSONArray> {
  try {
    const rows: Array<{
      migrationName: string;
      errorMessage: string | null;
      errorStack: string | null;
      attemptedAt: Date | string | null;
      hostName: string | null;
      appVersion: string | null;
    }> = await dataSource.query(
      `SELECT "migrationName", "errorMessage", "errorStack", "attemptedAt", "hostName", "appVersion"
       FROM "MigrationFailure"
       WHERE "migrationType" = $1 AND "deletedAt" IS NULL
       ORDER BY "attemptedAt" DESC
       LIMIT $2`,
      [migrationType, MAX_MIGRATION_FAILURES],
    );

    return rows.map((row: (typeof rows)[number]): JSONObject => {
      return {
        migrationName: String(row.migrationName),
        errorMessage: scrubSecretsFromText(String(row.errorMessage || "")),
        errorStack: row.errorStack
          ? scrubSecretsFromText(String(row.errorStack))
          : null,
        attemptedAt: toIsoOrNull(row.attemptedAt),
        hostName: row.hostName ? String(row.hostName) : null,
        appVersion: row.appVersion ? String(row.appVersion) : null,
      };
    });
  } catch {
    /*
     * Table absent (its migration is itself pending) or unreadable — the
     * status payload should still render, just without failure detail.
     */
    logger.debug(
      "AdminHealth: MigrationFailure table not readable (may be pending); reporting no failures",
    );
    return [];
  }
}

/*
 * The failed attempts, each with whether the database has applied its
 * migration since (#12883): a newer release's failed migration that it has
 * not is an upgrade that stopped (Common/Types/InstallationHealth/
 * UpgradeHealth), which this release's own list cannot tell.
 */
function withWhetherApplied(
  failures: JSONArray,
  appliedNames: Set<string>,
): JSONArray {
  return failures.map((failure: unknown): JSONObject => {
    const row: JSONObject = (failure || {}) as JSONObject;

    return {
      ...row,
      isApplied: appliedNames.has(String(row["migrationName"] || "")),
    };
  });
}

/*
 * Postgres (TypeORM) schema migration status: compare the migrations shipped
 * in this build against the rows recorded in the `migrations` table so an
 * operator can tell at a glance whether the schema is fully migrated.
 */
async function getPostgresMigrationStatus(): Promise<JSONObject> {
  const result: JSONObject = {
    connected: false,
    isUpToDate: false,
    totalDefined: 0,
    totalApplied: 0,
    totalPending: 0,
    latestDefinedMigration: null,
    latestAppliedMigration: null,
    pendingMigrations: [],
    migrationsAhead: [],
    recentFailures: [],
    lastFailedAt: null,
  };

  try {
    /*
     * Source-of-truth list of schema migrations compiled into this build, by
     * name: this process never loads the migrations themselves
     * (SchemaMigrationList).
     */
    const definedNames: Array<string> = await SchemaMigrationList.getNames();

    result["totalDefined"] = definedNames.length;

    // Newest migration this build knows about (highest epoch timestamp in name).
    const latestDefined: string | undefined = [...definedNames]
      .sort((a: string, b: string): number => {
        return (
          (parseMigrationTimestamp(a) || 0) - (parseMigrationTimestamp(b) || 0)
        );
      })
      .pop();

    if (latestDefined) {
      result["latestDefinedMigration"] = {
        name: latestDefined,
        timestamp: parseMigrationTimestamp(latestDefined),
      };
    }

    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource) {
      return result;
    }

    const rows: Array<{ name: string; timestamp: string }> =
      await dataSource.query(
        "SELECT name, timestamp FROM migrations ORDER BY timestamp ASC",
      );

    result["connected"] = true;
    result["totalApplied"] = rows.length;

    const appliedNames: Set<string> = new Set(
      rows.map((row: { name: string }): string => {
        return row.name;
      }),
    );

    const pending: Array<string> = definedNames.filter(
      (name: string): boolean => {
        return !appliedNames.has(name);
      },
    );

    result["pendingMigrations"] = pending;
    result["totalPending"] = pending.length;
    result["isUpToDate"] = pending.length === 0;

    // Recorded here and not shipped in this build: a newer OneUptime's (#12775).
    result[SCHEMA_MIGRATIONS_AHEAD_FIELD] = readSchemaMigrationsAhead({
      definedNames: definedNames,
      rows: rows,
    });

    const lastRow: { name: string; timestamp: string } | undefined =
      rows[rows.length - 1];

    if (lastRow) {
      result["latestAppliedMigration"] = {
        name: lastRow.name,
        timestamp: toNumberOrNull(lastRow.timestamp),
      };
    }

    // Why any of the above are pending: persisted failed attempts + last try.
    const failures: JSONArray = await getMigrationFailures(
      dataSource,
      "PostgresSchema",
    );
    result["recentFailures"] = withWhetherApplied(failures, appliedNames);
    result["lastFailedAt"] =
      failures.length > 0 ? (failures[0] as JSONObject)["attemptedAt"] : null;
  } catch (err) {
    logger.error("AdminHealth: failed to read Postgres migration status");
    logger.error(err);
    // Why it could not be read, so the doctor says so rather than none pending (#12759).
    result["error"] = scrubSecretsFromText(
      err instanceof Error ? err.message : String(err),
    );
  }

  return result;
}

/*
 * Data migrations (ClickHouse schema + data backfills) run in a fixed array
 * order and record themselves in the Postgres `DataMigrations` table on
 * success. Because the runner halts the chain at the first failure, the first
 * pending migration is the one that is blocking every migration after it.
 */
async function getDataMigrationStatus(): Promise<JSONObject> {
  const result: JSONObject = {
    connected: false,
    isUpToDate: false,
    totalDefined: 0,
    totalApplied: 0,
    totalPending: 0,
    latestDefinedMigration: null,
    lastExecutedMigration: null,
    nextPendingMigration: null,
    pendingMigrations: [],
    migratedBy: null,
    recentFailures: [],
    lastFailedAt: null,
  };

  try {
    // Ordered list of data / ClickHouse migrations compiled into this build.
    const definedNames: Array<string> = distinctNames(
      DataMigrationsList.map((migration: { name: string }): string => {
        return migration.name;
      }),
    );

    result["totalDefined"] = definedNames.length;

    if (definedNames.length > 0) {
      result["latestDefinedMigration"] = {
        name: definedNames[definedNames.length - 1],
      };
    }

    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource) {
      return result;
    }

    const rows: Array<AppliedDataMigrationRow> = await dataSource.query(
      'SELECT name, "executedAt" FROM "DataMigrations" WHERE executed = true',
    );

    result["connected"] = true;

    const status: ReturnType<typeof readAppliedDataMigrations> =
      readAppliedDataMigrations({ definedNames: definedNames, rows: rows });

    result["totalApplied"] = status.totalApplied;

    const pending: Array<string> = status.pending;

    result["pendingMigrations"] = pending;
    result["totalPending"] = pending.length;
    result["isUpToDate"] = pending.length === 0;
    result["nextPendingMigration"] = pending[0] || null;

    const lastExecuted: AppliedDataMigrationRow | null = status.lastExecuted;

    if (lastExecuted) {
      result["lastExecutedMigration"] = {
        name: lastExecuted.name,
        executedAt: lastExecuted.executedAt,
      };
    }

    // Persisted failed attempts so the card can explain a halted chain.
    const failures: JSONArray = await getMigrationFailures(
      dataSource,
      "DataMigration",
    );
    // Any executed row: a newer release's own data migrations too (#12883).
    result["recentFailures"] = withWhetherApplied(
      failures,
      new Set(
        rows.map((row: AppliedDataMigrationRow): string => {
          return row.name;
        }),
      ),
    );
    result["lastFailedAt"] =
      failures.length > 0 ? (failures[0] as JSONObject)["attemptedAt"] : null;

    // The newest version ahead of this build that ran the migrations here (#12775).
    const migratedBy: MigratedBy | null = readMigratedByAhead({
      definedNames: await SchemaMigrationList.getNames(),
      rows: rows,
    });
    result[DATA_MIGRATED_BY_FIELD] = migratedBy
      ? { version: migratedBy.version, at: migratedBy.at }
      : null;
  } catch (err) {
    logger.error("AdminHealth: failed to read data migration status");
    logger.error(err);
    // Why it could not be read, so the doctor says so rather than none pending (#12759).
    result["error"] = scrubSecretsFromText(
      err instanceof Error ? err.message : String(err),
    );
  }

  return result;
}

async function getMigrationStatus(): Promise<JSONObject> {
  const [postgres, dataMigrations] = await Promise.all([
    getPostgresMigrationStatus(),
    getDataMigrationStatus(),
  ]);

  /*
   * The latest runs of the migrations, newest first, with one indexed query
   * (#12883): null before MigrationRun exists.
   */
  const runs: Array<MigrationRunSnapshot> | null =
    await MigrationRunReader.readLatest(PostgresAppInstance.getDataSource());

  /*
   * An upgrade to a newer release that has not finished (#12883): while it
   * is under way, or stuck, this older release answers. Its latest run says
   * how it goes; without one, the failures its migrations recorded say
   * whether it stopped.
   */
  const upgrade: InstallationHealthUpgrade | null = UpgradeHealthUtil.fromRuns({
    currentVersion: AppVersion,
    runs: runs || [],
    failures: [
      ...UpgradeHealthUtil.readFailures(postgres["recentFailures"]),
      ...UpgradeHealthUtil.readFailures(dataMigrations["recentFailures"]),
    ],
    nowMs: OneUptimeDate.getCurrentDate().getTime(),
  });

  /*
   * What the latest ClickHouse schema sync could not do, and the startup
   * migrations that failed and have not run since (#12891): each step
   * reported to the log alone.
   */
  const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
    PostgresAppInstance.getDataSource();
  const clickhouseSchema: ClickhouseSchemaSyncSnapshot | null =
    await ClickhouseSchemaSyncLog.readLatest(dataSource);
  const startupMigrationFailures: JSONArray = dataSource
    ? await getMigrationFailures(dataSource, "StartupMigration")
    : [];

  return {
    postgres,
    dataMigrations,
    upgrade: upgrade ? (upgrade as unknown as JSONObject) : null,
    // The latest run, of any release, for the Migrations page.
    run: runs && runs[0] ? (runs[0] as unknown as JSONObject) : null,
    clickhouseSchema: clickhouseSchema
      ? (clickhouseSchema as unknown as JSONObject)
      : null,
    startupMigrations: { recentFailures: startupMigrationFailures },
  };
}

/*
 * Full Postgres schema (tables + columns) read from information_schema. We
 * deliberately dump structure only — never row data — so the support bundle is
 * safe to share with OneUptime for diagnostics.
 */
async function getPostgresSchema(): Promise<JSONObject> {
  const result: JSONObject = {
    connected: false,
    serverVersion: null,
    databaseSizeInBytes: null,
    tableCount: 0,
    tables: [],
  };

  try {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource) {
      return result;
    }

    result["connected"] = true;

    const versionRows: Array<{ server_version: string }> =
      await dataSource.query("SHOW server_version");
    result["serverVersion"] = versionRows?.[0]?.server_version || null;

    const sizeRows: Array<{ size: string }> = await dataSource.query(
      "SELECT pg_database_size(current_database()) AS size",
    );
    result["databaseSizeInBytes"] = toNumberOrNull(sizeRows?.[0]?.size);

    const columnRows: Array<{
      table_name: string;
      column_name: string;
      data_type: string;
      is_nullable: string;
      column_default: string | null;
      character_maximum_length: number | null;
    }> = await dataSource.query(
      `SELECT table_name, column_name, data_type, is_nullable, column_default, character_maximum_length
       FROM information_schema.columns
       WHERE table_schema = 'public'
       ORDER BY table_name ASC, ordinal_position ASC`,
    );

    // Group the flat column list into one entry per table, preserving order.
    const tableMap: Map<string, JSONArray> = new Map();

    for (const row of columnRows) {
      const columns: JSONArray = tableMap.get(row.table_name) || [];
      columns.push({
        name: row.column_name,
        type: row.data_type,
        nullable: row.is_nullable === "YES",
        default: redactDefaultExpression(row.column_default),
        maxLength: toNumberOrNull(row.character_maximum_length),
      });
      tableMap.set(row.table_name, columns);
    }

    const tables: JSONArray = [];
    for (const [name, columns] of tableMap) {
      tables.push({ name, columns });
    }

    result["tables"] = tables;
    result["tableCount"] = tables.length;
  } catch (err) {
    logger.error("AdminHealth: failed to dump Postgres schema");
    logger.error(err);
  }

  return result;
}

/*
 * Full ClickHouse schema. system.tables.create_table_query gives the exact DDL
 * (engine, ordering keys, codecs) for every table and materialized view in the
 * configured database — exactly what we need to diagnose schema drift.
 */
async function getClickhouseSchema(): Promise<JSONObject> {
  const result: JSONObject = {
    connected: false,
    database: ClickhouseDatabaseName,
    serverVersion: null,
    tableCount: 0,
    tables: [],
  };

  try {
    const client: ReturnType<typeof ClickhouseAppInstance.getDataSource> =
      ClickhouseAppInstance.getDataSource();

    if (!client) {
      return result;
    }

    result["connected"] = true;

    const versionResult: ClickhouseJsonResult = (await (
      await client.query({
        query: "SELECT version() AS version",
        format: "JSON",
      })
    ).json()) as ClickhouseJsonResult;
    result["serverVersion"] = versionResult.data?.[0]?.["version"] || null;

    const tablesResult: ClickhouseJsonResult = (await (
      await client.query({
        query:
          "SELECT name, engine, create_table_query FROM system.tables WHERE database = currentDatabase() ORDER BY name ASC",
        format: "JSON",
      })
    ).json()) as ClickhouseJsonResult;

    const tables: JSONArray = (tablesResult.data || []).map(
      (row: JSONObject): JSONObject => {
        return {
          name: String(row["name"]),
          engine: String(row["engine"]),
          createTableQuery: redactDdlSecrets(String(row["create_table_query"])),
        };
      },
    );

    result["tables"] = tables;
    result["tableCount"] = tables.length;
  } catch (err) {
    logger.error("AdminHealth: failed to dump ClickHouse schema");
    logger.error(err);
  }

  return result;
}

/*
 * Operationally-relevant configuration, redacted. We emit values ONLY for an
 * explicit allow-list of non-secret keys (pool sizes, timeouts, feature flags,
 * datastore host/port) — never usernames, passwords, secrets, tokens, OTLP auth
 * headers or TLS material. Knowing the effective tuning is most of what we need
 * to reason about pool exhaustion, timeouts and disabled subsystems.
 */
export const SUPPORT_CONFIG_ALLOW_LIST: Array<string> = [
  "NODE_ENV",
  "HOST",
  /*
   * What the operator asked for, as configured. The edition this process
   * actually runs is instance.edition (with instance.license).
   */
  "IS_ENTERPRISE_EDITION",
  "ONEUPTIME_EDITION",
  "BILLING_ENABLED",
  "LOG_LEVEL",
  "APP_VERSION",
  "GIT_SHA",
  "RUN_DATABASE_MIGRATIONS_ON_BOOT",
  /*
   * Whether an uncaught exception, or a promise rejection nothing handled,
   * ends the process (#12922): the first thing to check when a process
   * restarts after "Uncaught exception" in its log, or never does. Booleans.
   */
  "EXIT_ON_UNCAUGHT_EXCEPTION",
  "EXIT_ON_UNHANDLED_REJECTION",
  /*
   * The first thing to check when an IP allowlist matches nobody, or matches
   * everybody: a wrong hop count is the usual cause of both.
   */
  "TRUSTED_PROXY_HOPS",
  "DISABLE_TELEMETRY",
  "DISABLE_TELEMETRY_INGESTION",
  "DISABLE_UPDATE_CHECK",
  "DISABLE_INSTANCE_CHECK_IN",
  "DISABLE_QUEUE_WORKERS",
  /*
   * Whether this process records that OneUptime is receiving data. The first
   * thing to check when hosts or monitors went down during a OneUptime
   * outage on a deployment with separate workers: a worker no ingress
   * reaches that still records it hides every outage of the ingress tier
   * from the receiving ledger (issue #2825). A boolean.
   */
  "RECEIVES_INGRESS_TRAFFIC",
  "DISABLE_AUTOMATIC_INCIDENT_CREATION",
  "DISABLE_AUTOMATIC_ALERT_CREATION",
  /*
   * On-call calendar feeds: the kill switch answers "503 on every feed" and
   * the rate-limit tuning answers "429 for a whole office" — the two feed
   * troubleshooting scenarios the docs point operators at. All non-secret:
   * a boolean and three small integers (requests per window).
   */
  "DISABLE_ON_CALL_CALENDAR_FEED",
  "ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS",
  "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
  "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW",
  /*
   * OAuth sign-in for the MCP server: the first two things to check when MCP
   * clients cannot sign in at all, or can register but cannot be recognised
   * by their metadata document. Both are booleans.
   */
  "DISABLE_MCP_OAUTH",
  "DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS",
  "DATABASE_HOST",
  "DATABASE_PORT",
  "DATABASE_NAME",
  "DATABASE_MAX_OPEN_CONNECTIONS",
  "DATABASE_STATEMENT_TIMEOUT_MS",
  "DATABASE_LOCK_TIMEOUT_MS",
  "DATABASE_QUERY_TIMEOUT_MS",
  "DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS",
  "DATABASE_CONNECTION_TIMEOUT_MS",
  "DATABASE_IDLE_TIMEOUT_MS",
  "DATABASE_CONNECTION_MAX_LIFETIME_MS",
  "DATABASE_IDLE_SESSION_TIMEOUT_MS",
  "DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS",
  /*
   * How the pool is shared, the first thing to check when sign-ins time out
   * while jobs or probes are busy, or when probes are answered busy (issue
   * #7920), and the Test Monitor lane's own (#10819), the first thing to
   * check when Test Monitor runs time out. Small integers, set only when the
   * defaults were overridden. And how long a queue job waits for one of its
   * connections (#12158), the first thing to check when jobs fail with
   * "timeout exceeded when trying to connect".
   */
  "DATABASE_MAX_QUEUE_JOB_CONNECTIONS",
  "DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS",
  "PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS",
  "PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS",
  "CLICKHOUSE_HOST",
  "CLICKHOUSE_PORT",
  "CLICKHOUSE_DATABASE",
  "CLICKHOUSE_IS_HOST_HTTPS",
  "CLICKHOUSE_MAX_OPEN_CONNECTIONS",
  "CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS",
  "VALKEY_HOST",
  "VALKEY_PORT",
  "VALKEY_DB",
  "VALKEY_IP_FAMILY",
  "VALKEY_QUEUE_HOST",
  "VALKEY_QUEUE_PORT",
  "VALKEY_QUEUE_DB",
  "VALKEY_QUEUE_SENTINELS",
  "VALKEY_QUEUE_SENTINEL_NAME",
  /*
   * The names these carried until 13.0.0. getRedactedConfig() reports only keys
   * actually present in process.env, so dropping them would leave an instance
   * still on the deprecated spelling with no cache host, port or database in its
   * support bundle at all -- silently, and precisely when the cache is the
   * suspect.
   */
  "REDIS_HOST",
  "REDIS_PORT",
  "REDIS_DB",
  "REDIS_IP_FAMILY",
  "WORKFLOW_TIMEOUT_IN_MS",
  "WORKFLOW_SCRIPT_TIMEOUT_IN_MS",
];

/*
 * Defence-in-depth: even though the allow-list above is curated, drop any key
 * that looks like a credential. This guarantees the "no secrets" promise holds
 * even if a sensitive key is mistakenly added to the allow-list in the future.
 * The rule, and the carve-out below, are Common/Server/Utils/SecretPatterns.json's,
 * which the command-line support bundles read too (#12797).
 */
const SECRET_KEY_PATTERN: RegExp = SECRET_SETTING_NAME_PATTERN;

/*
 * Allow-listed keys that trip SECRET_KEY_PATTERN on a substring but are not
 * credentials. ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW contains
 * "TOKEN" only because the limit is counted PER feed token — the value itself
 * is a small integer (requests per window), never a token. The two
 * DISABLE_MCP_OAUTH switches match "AUTH" inside "OAUTH"; each is a boolean
 * that says whether MCP clients can sign in at all, which is the first thing
 * support needs to read when they cannot. Add a key to the exceptions of
 * SecretPatterns.json only when its VALUE is provably non-secret.
 */
export const SECRET_KEY_PATTERN_EXCEPTIONS: Set<string> = new Set<string>(
  SECRET_SETTING_NAME_EXCEPTIONS,
);

export function getRedactedConfig(): JSONObject {
  const config: JSONObject = {};

  for (const key of SUPPORT_CONFIG_ALLOW_LIST) {
    if (
      !SECRET_KEY_PATTERN_EXCEPTIONS.has(key) &&
      SECRET_KEY_PATTERN.test(key)
    ) {
      // Allow-list entry looks sensitive — skip rather than risk a leak.
      continue;
    }

    const value: string | undefined = process.env[key];

    if (typeof value !== "undefined") {
      config[key] = value;
    }
  }

  return config;
}

/*
 * Process and host runtime: uptime, memory pressure, CPU count and load. This
 * is what we ask for when an instance is OOMing, restarting or running slow.
 * None of it is customer data.
 */
export function getRuntimeInfo(): JSONObject {
  const memory: NodeJS.MemoryUsage = process.memoryUsage();

  return {
    processUptimeSeconds: Math.round(process.uptime()),
    platform: process.platform,
    arch: process.arch,
    hostname: os.hostname(),
    cpuCount: os.cpus().length,
    systemTotalMemoryBytes: os.totalmem(),
    systemFreeMemoryBytes: os.freemem(),
    loadAverage: os.loadavg(),
    processMemory: {
      rssBytes: memory.rss,
      heapTotalBytes: memory.heapTotal,
      heapUsedBytes: memory.heapUsed,
      externalBytes: memory.external,
    },
    // Since this process started: counts and times, never a message (#12922).
    processFaults: ProcessFaults.getCounts(),
  };
}

/*
 * The edition and license this process actually runs with, for the support
 * bundle. Never the raw IS_ENTERPRISE_EDITION variable: that only says what an
 * operator asked for, and an install that set it on the Community image (or
 * runs the Enterprise image with a lapsed license) is exactly the kind we get
 * support bundles from.
 */
function getSupportBundleEdition(): string {
  return EnterpriseEdition.isLoaded() ? "Enterprise" : "Community";
}

/*
 * License status for the support bundle: the state and dates support needs to
 * explain a locked dashboard or a read-only setting, never the key or token.
 * Null on the Community Edition. A failed read is reported, not thrown, so the
 * bundle still downloads.
 */
async function getSupportBundleLicense(): Promise<JSONObject | null> {
  if (!EnterpriseEdition.isLoaded()) {
    return null;
  }

  try {
    const snapshot: EnterpriseLicenseSnapshot | null =
      await EnterpriseEdition.getLicenseSnapshot();

    if (!snapshot) {
      return { status: "unknown" };
    }

    return {
      status: snapshot.status,
      verification: snapshot.verification,
      graceReason: snapshot.graceReason || null,
      expiresAt: toIsoOrNull(snapshot.expiresAt || null),
      graceEndsAt: toIsoOrNull(snapshot.graceEndsAt || null),
      isEvaluation: snapshot.isEvaluation,
      userLimit: snapshot.userLimit,
      features:
        snapshot.features === "all" ? "all" : [...snapshot.features].sort(),
      instanceHealthAvailable: await EnterpriseEdition.isFeatureAvailable(
        EnterpriseFeature.InstanceHealth,
      ),
    };
  } catch (err) {
    logger.error("AdminHealth: failed to read the license for the bundle");
    logger.error(err);
    return { status: "unknown" };
  }
}

/*
 * ---------------------------------------------------------------------------
 * Editions
 *
 * The routes below that do real work answer on every edition:
 * /clickhouse-capacity, /capacity and /instance-health-logs (ClickHouse
 * capacity alerts, automatic pruning and the capacity checks are Community
 * features, and the instance log is their audit trail), /migrations and
 * /support-bundle.
 *
 * The live OneUptime Health dashboards and the query console are part of the
 * OneUptime Enterprise Edition and live in the enterprise module
 * (ee/Server/AdminHealth); the fallbacks at the end of this file answer their
 * paths when that module does not. The raw IS_ENTERPRISE_EDITION variable is
 * never read here.
 * ---------------------------------------------------------------------------
 */

/*
 * ClickHouse capacity is available on every edition: the capacity alerts and
 * automatic pruning it backs run on the Community Edition too, and an
 * operator has to be able to see how full the disk is before turning pruning
 * on.
 */
router.get(
  "/clickhouse-capacity",
  MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        await getClickhouseStats(),
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * The ClickHouse mutations that are unfinished or failed, why each failed,
 * the merges running and the settings that bound inserts (#12791,
 * Common/Types/InstallationHealth/ClickhouseMutations): what the
 * ClickHouse page's "Mutations and merges" card shows, and where the
 * mutation and insert findings send the admin. Every edition: they can be
 * followed on any. Never a mutation's command, which can hold the values
 * of rows. A master admin's session only, as /capacity: the page is this
 * route's reader, and the support bundle carries the same.
 */
router.get(
  "/clickhouse-mutations",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(
          JSON.stringify(await getClickhouseMutations()),
        ) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Each copy of each connected probe that reported in the last 5 minutes:
 * its hostname, version, last report and what is wrong with it (#12791,
 * Common/Types/InstallationHealth/ProbeReplicas). What the Global Probes
 * page's "Probe replicas" card shows, and where the finding about a
 * probe's copies sends the admin. Every edition. `checked` is false while
 * PostgreSQL or Valkey, which keep them, do not answer. A master admin's
 * session only, as /capacity: the page is this route's reader, and the
 * support bundle carries the same.
 */
router.get(
  "/probe-replicas",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      let fleet: ProbeFleetDiagnosticsSummary | null = null;

      try {
        fleet = await readProbeFleetDiagnostics();
      } catch (err) {
        logger.error("AdminHealth: failed to read the probes' replicas");
        logger.error(err);
      }

      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(getProbeReplicasAnswer(fleet))) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Each query waiting on a PostgreSQL lock, with the query that holds it
 * (#12785, Common/Types/InstallationHealth/PostgresLockWaits): what the
 * PostgreSQL page's "Lock waits" card shows on every edition, and where
 * the lock-wait finding sends the admin. It holds the first characters
 * of each statement, which can hold the values of rows: a master admin's
 * session only, never the master API key, as /postgres-activity, and
 * the support bundle never carries them.
 */
router.get(
  "/postgres-lock-waits",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(await getPostgresLockWaits())) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Each queue with failed jobs: how many failed and wait, and the reasons
 * its latest failed jobs gave, grouped (#12785,
 * Common/Types/InstallationHealth/QueueFailures). What the Background
 * Queues page's "Why jobs failed" card shows on every edition, and where
 * the backlog finding sends the admin. Only the reasons, never a job's
 * data. A master admin's session only, as /capacity: the page is this
 * route's reader, and the support bundle carries the same.
 */
router.get(
  "/queue-failures",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(await getQueueFailures())) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * What this server is about to run out of (Common/Types/InstanceCapacity):
 * Valkey memory, the background jobs, PostgreSQL connections and the global
 * probes, each against its limit, with the setting that gives it more room -
 * evaluated now, with the hysteresis the Workers' capacity job emails the
 * master admins by, so OneUptime Health > Capacity and the email agree.
 * Every edition: a server running out of room stops whatever it runs.
 *
 * A master admin's session only, as /visitor-addresses: the routes the
 * master API key opens are each documented in the API reference
 * (APIReference/Service/MasterAdminApis), and the page is this route's
 * reader.
 */
router.get(
  "/capacity",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const answer: InstanceCapacityAnswer = await getInstanceCapacityAnswer();

      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(answer)) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Which scale profile fits what this server measured, and the change that
 * gets it there (#12915, Common/Types/Capacity/CapacityPlan): the
 * telemetry of the last 30 days, what ClickHouse's disk settles at, the
 * capacity checks and how the server was installed, with a helm upgrade
 * or config.env lines ready to copy. Every edition, as /capacity: a server
 * outgrowing its size is an operator's question on any. A master admin's
 * session only, as /capacity; the page is this route's reader.
 */
router.get(
  "/capacity/plan",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const plan: CapacityPlan = await getCapacityPlan();

      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(plan)) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * When OneUptime was not receiving, and the telemetry it accepted and then
 * lost, with why, over the last `days` (7 unless asked, 90 at most): what
 * the Health page's "Downtime and lost telemetry" card shows (#12761,
 * Common/Types/InstallationHealth/ReceivingHistory). Every edition: the
 * operator who has to explain a missing hour needs it on any. `checked` is
 * false while PostgreSQL, which keeps both records, is not there.
 *
 * A master admin's session only, as /capacity: the routes the master API
 * key opens are each documented in the API reference, and the support
 * bundle, which it opens, holds the last month of both.
 */
router.get(
  "/receiving",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const days: number = ReceivingHistoryUtil.readDays(
        req.query["days"],
        RECEIVING_HISTORY_CARD_DAYS,
      );
      const history: ReceivingHistory | null = await readReceivingHistory({
        days: days,
      });

      return Response.sendJsonObjectResponse(
        req,
        res,
        history
          ? ReceivingHistoryUtil.toJSON(history)
          : ReceivingHistoryUtil.uncheckedJSON(days),
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * The instance health log: every capacity notification and automatic
 * ClickHouse pruning run this instance recorded (plus the Postgres and Valkey
 * notifications on the Enterprise Edition). Available on every edition, because
 * pruning is a Community feature that drops telemetry partitions, and this is
 * the only record of what it dropped and why.
 */
router.get(
  "/instance-health-logs",
  MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const logs: Array<InstanceHealthLog> =
        await InstanceHealthLogService.findBy({
          query: {},
          select: {
            _id: true,
            eventType: true,
            status: true,
            message: true,
            messageTemplate: true,
            messageValues: true,
            completedAt: true,
            nextCheckAt: true,
            capacityBeforePercent: true,
            capacityAfterPercent: true,
            thresholdPercent: true,
            targetPercent: true,
            estimatedFreedBytes: true,
            metadata: true,
            createdAt: true,
          },
          sort: {
            createdAt: SortOrder.Descending,
          },
          skip: 0,
          limit: 50,
          props: {
            isRoot: true,
          },
        });

      const items: JSONArray = logs.map(
        (log: InstanceHealthLog): JSONObject => {
          return {
            _id: log._id || null,
            eventType: log.eventType || null,
            status: log.status || null,
            message: log.message || "",
            // Its words, which the page writes in the reader's language (#12803).
            messageTemplate: log.messageTemplate || null,
            messageValues: log.messageValues || null,
            completedAt: toIsoOrNull(log.completedAt),
            nextCheckAt: toIsoOrNull(log.nextCheckAt),
            capacityBeforePercent: log.capacityBeforePercent ?? null,
            capacityAfterPercent: log.capacityAfterPercent ?? null,
            thresholdPercent: log.thresholdPercent ?? null,
            targetPercent: log.targetPercent ?? null,
            estimatedFreedBytes: log.estimatedFreedBytes ?? null,
            metadata: log.metadata || null,
            createdAt: toIsoOrNull(log.createdAt),
          };
        },
      );

      return Response.sendJsonObjectResponse(req, res, { logs: items });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Diagnostic logs (#12830): every OneUptime process's warnings and errors
 * of the last day (#12827), filtered by the query's level, role, replica,
 * minutes, search (an error reference, or words) and limit
 * (readFleetLogQuery), and what it can read of the datastores' - the
 * PostgreSQL log tail when it is collected, ClickHouse's errors and logs
 * from its system tables, Valkey's SLOWLOG and counters. `part=application`
 * answers the processes' lines alone, for a filter that changed, without
 * reading the datastores again. Every edition: the support bundle, which
 * every edition downloads, carries the same, and an admin asking why
 * something fails reads it here rather than in a JSON file. Master admins
 * and the master API key only, as before; scrubbed of credentials, but a
 * log can hold customer data.
 */
router.get(
  "/logs",
  MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const query: FleetLogQuery = readFleetLogQuery(
        req.query as Record<string, unknown>,
      );

      if (req.query["part"] === "application") {
        return Response.sendJsonObjectResponse(req, res, {
          application: await getApplicationLogs(query),
        });
      }

      const data: JSONObject = await getDiagnosticLogs(query);
      return Response.sendJsonObjectResponse(req, res, data);
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Migration status is intentionally NOT gated behind the Enterprise Edition:
 * every self-hosting operator (Community included) needs to confirm their
 * schema is fully migrated, and this is the data we ask them for when they
 * report an upgrade problem.
 */
router.get(
  "/migrations",
  MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const data: JSONObject = await getMigrationStatus();
      return Response.sendJsonObjectResponse(req, res, data);
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Every scheduled job, with its schedule, its last run, how that ended and
 * how many runs in a row failed (#12929, AdminHealthScheduledJobs): read
 * from the record each run leaves in Valkey, so it needs no OpenTelemetry
 * exporter. Every edition: "is retention running?" and "why was nobody
 * escalated?" are every operator's questions. A master admin's session
 * only, as /capacity: the Scheduled Jobs page is its reader.
 */
router.get(
  "/scheduled-jobs",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(
          JSON.stringify(await getScheduledJobsAnswer()),
        ) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * The background jobs that failed in the last hour, by queue and name, with
 * when each first and last failed and why it last did (#12932,
 * AdminHealthJobFailures) - the jobs that remove themselves when done too.
 * Every edition: the Community Edition has no Background Queues page, and
 * "which job keeps failing, and why?" is every operator's question. Never
 * a job's data. A master admin's session only, as /scheduled-jobs: the
 * Health overview is its reader.
 */
router.get(
  "/job-failures",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(
          JSON.stringify(await getJobFailuresAnswer(SUPPORT_QUEUE_NAMES)),
        ) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * How every project's notifications went in the last hour and the last 24
 * hours, by channel, and why they failed (#12948, AdminHealthDelivery):
 * counted in Valkey as each is sent, so it needs no OpenTelemetry
 * exporter. Every edition: "are pages going out?" is every operator's
 * question. Never a phone number, an address or a name. A master admin's
 * session only, as /scheduled-jobs: the Delivery page is its reader.
 */
router.get(
  "/delivery",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(await getDeliveryAnswer())) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Retry or discard the failed jobs a queue keeps, every one or those of
 * the job named in the body ({ job }), and say how many (#12933,
 * AdminHealthFailedJobs). Every edition: the audit log's failed jobs are
 * entries ClickHouse never stored, and Bull Board, off by default, was the
 * only way to retry them. A master admin's session only, as
 * /job-failures, whose card offers them; each use is recorded in
 * OneUptime Health > Instance Logs. The Enterprise router answers only GETs
 * under /queues, so these reach this router on every edition.
 */
router.post(
  "/queues/:queueName/failed-jobs/retry",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        (await answerFailedJobsAction({
          action: QueueFailedJobsAction.Retry,
          req: req,
        })) as unknown as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/queues/:queueName/failed-jobs/discard",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        (await answerFailedJobsAction({
          action: QueueFailedJobsAction.Discard,
          req: req,
        })) as unknown as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Run a fix OneUptime applies itself, from a finding of OneUptime Health
 * (#12802, AdminHealthActions): pruning turned on, a test email, a queue's
 * failed jobs retried, the pending migrations run, and on the Enterprise
 * Edition a failed ClickHouse mutation killed or a blocking PostgreSQL
 * process ended. A master admin's session only, never the master API key,
 * and only once it has confirmed it's its person's (re-authentication).
 * Each run is recorded in OneUptime Health > Instance Logs.
 */
router.post(
  "/actions/:kind",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        (await answerInstallationHealthAction(req)) as unknown as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Whether OneUptime tells the people who sign in apart: the private network
 * addresses several different people signed in from in the last 30 days
 * (Common/Server/Utils/InstanceHealth/SharedVisitorAddresses). The Health
 * page shows them when there are any, with what the operator can change -
 * every per-address limit and IP allowlist counts those people as one.
 * Available on every edition. A master admin's session only, like the
 * query console: it lists addresses inside the operator's network.
 */
router.get(
  "/visitor-addresses",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const report: SharedVisitorAddressesReport =
        await getSharedVisitorAddresses();

      return Response.sendJsonObjectResponse(req, res, {
        checked: report.checked,
        windowDays: report.windowDays,
        minimumPeople: report.minimumPeople,
        trustedProxyHops: report.trustedProxyHops,
        addressCount: report.addressCount,
        addresses: report.addresses.map(
          (shared: SharedVisitorAddress): JSONObject => {
            return {
              address: shared.address,
              people: shared.people,
              lastSeenAt: shared.lastSeenAt,
            };
          },
        ),
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Every server process - app, worker, ingest, telemetry writer - with its
 * version, its memory and its restarts, and the boots that ended in the
 * last day with how each ended: a failed boot with its first error line
 * (#12763, ProcessRegistry). OneUptime Health > Processes reads it. Every
 * edition: a process that keeps restarting breaks any install. Null while
 * Valkey cannot be read. A master admin's session only, as /capacity.
 */
router.get(
  "/processes",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const processes: ProcessFleet | null = await ProcessRegistry.read();

      // The settings' fingerprints are compared here, and never sent (#12772).
      return Response.sendJsonObjectResponse(req, res, {
        processes: processes
          ? (JSON.parse(
              JSON.stringify(ProcessHealthUtil.withoutFingerprints(processes)),
            ) as JSONObject)
          : null,
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Every part of OneUptime and the release it runs (#12772): this server,
 * every server process (ProcessRegistry), every global probe with its
 * replicas, every global Runner, and each datastore with its version.
 * OneUptime Health > Versions reads it, on every edition: after an upgrade,
 * what did not follow it breaks any install. What could not be read is
 * null, never empty. A master admin's session only, as /processes.
 */
router.get(
  "/versions",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const versions: InstallationVersions = await readInstallationVersions();

      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(versions)) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Every global probe and global Runner on one page (#12966): each one's
 * status, its release, when it was last seen, and a global probe's
 * replicas that report and how busy they are. OneUptime Health > Fleet
 * reads it, on every edition. What could not be read is null, never empty.
 * A master admin's session only, as /versions.
 */
router.get(
  "/fleet",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const fleet: InstallationFleet = await readInstallationFleet();

      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(fleet)) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * ---------------------------------------------------------------------------
 * What is wrong with this installation (#6826)
 *
 * /api/admin/health/doctor answers the findings of
 * Common/Types/InstallationHealth: the datastores, the migrations,
 * ClickHouse's disks, the queues, the global probes that are behind, the
 * version and the server setup checklist, worst first, each with its fix. Every edition: a self-hoster
 * who cannot tell why their server is broken needs the answer, not an
 * upsell.
 *
 * GET is read by the Admin Dashboard's OneUptime Health overview, with a
 * master admin's session or the master API key. POST is read by
 * `npm run doctor` on a Docker Compose host and by
 * HelmChart/Public/diagnose.sh inside the app pod, with the cluster key
 * (ONEUPTIME_SECRET) that the host's config.env and the pod already hold, so
 * neither needs an API key set up first. Like every route that takes the
 * cluster key, the POST is handed ClusterKeyAuthorization's check by the
 * router, and the key is never read here (Common's ClusterKeyGuard). The
 * answer is read-only and carries yes/no answers and fixes, never a
 * setting's value.
 * ---------------------------------------------------------------------------
 */

// Which datastores answered, for the reader of ClickHouse's health.
export interface InstallationHealthClickhouseHealthAnswering {
  isClickhouseConnected: boolean;
  isValkeyConnected: boolean;
}

/*
 * ClickHouse's disks on the replicas that answered, and the replicas that
 * did not (#12759): one down hides only its own disks.
 */
export interface InstallationHealthClickhouseDisks {
  disks: InstallationHealthFacts["clickhouseDisks"];
  unansweredReplicas: Array<string>;
}

/*
 * Each fact's reader, so the tests can answer them without a datastore.
 * With what tells why a datastore did not answer (#12767).
 */
export interface InstallationHealthReaders
  extends InstallationHealthDatastoreErrorReaders {
  isPostgresConnected: () => Promise<boolean>;
  // Handed a signal that aborts at the ping deadline, for its query (#12767).
  isClickhouseConnected: (signal?: AbortSignal) => Promise<boolean>;
  isValkeyConnected: () => Promise<boolean>;
  isQueueValkeySeparate?: () => boolean;
  isQueueValkeyConnected?: () => Promise<boolean>;
  valkeyHealth?: () => Promise<InstallationHealthValkeySnapshot | null>;
  queueValkeyHealth?: () => Promise<InstallationHealthValkeySnapshot | null>;
  // Handed the doctor's own connection while OneUptime's pool is full (#12767).
  postgresHealth?: (
    outsidePool?: PostgresQuery,
  ) => Promise<InstallationHealthPostgresSnapshot | null>;
  /*
   * Its ClickHouse half is read only while ClickHouse answers, and whether
   * inserts are held back only while Valkey does (#12759).
   */
  clickhouseHealth?: (
    answering?: InstallationHealthClickhouseHealthAnswering,
    // Aborts at the read's deadline, for its queries (#12760).
    signal?: AbortSignal,
  ) => Promise<InstallationHealthClickhouseSnapshot | null>;
  // What each datastore that answered says it runs (#12893).
  datastoreVersions?: (
    answering: DatastoresAnswering,
    // Aborts at the read's deadline, for ClickHouse's query (#12760).
    signal?: AbortSignal,
  ) => Promise<InstallationHealthDatastoreVersions>;
  migrations: () => Promise<JSONObject>;
  /*
   * With the replicas that did not answer, where the reader says (#12759).
   * The signal aborts at the read's deadline, for its queries (#12760).
   */
  clickhouseDisks: (
    signal?: AbortSignal,
  ) => Promise<
    | InstallationHealthFacts["clickhouseDisks"]
    | InstallationHealthClickhouseDisks
  >;
  queues: () => Promise<JSONArray>;
  /*
   * When OneUptime was not receiving, and the telemetry it lost, over the
   * last day (#12761): both records are in PostgreSQL.
   */
  receivingHistory?: () => Promise<ReceivingHistory | null>;
  // Who works the queues on this install, for the fixes (#12927).
  queueWorkers?: () => InstallationHealthQueueWorkers;
  /*
   * Whether this is the Enterprise Edition, whose Health has the Background
   * Queues page the queues' findings link to (#12932).
   */
  isEnterpriseEdition?: () => boolean;
  // OneUptime's own checks that are late (#12927); null when their runs could not be read.
  ownChecks?: () => Promise<InstallationHealthOwnChecks | null>;
  /*
   * The scheduled jobs that do not run, keep failing or are skipped
   * (#12929); null when the records of their runs could not be read.
   */
  scheduledJobs?: () => Promise<InstallationHealthScheduledJobs | null>;
  /*
   * The heartbeat someone outside watches (#12784); null on a server that
   * sends none, or while it could not be read.
   */
  selfHeartbeat?: () => Promise<InstallationHealthSelfHeartbeat | null>;
  /*
   * The scheduled doctor's last reports from the host and the cluster, as
   * OneUptime Health says them now (#12820): none where no doctor reports.
   */
  hostChecks?: () => Promise<Array<HostChecksFact>>;
  /*
   * Every server process and how its boots ended (#12763), from what each
   * writes to Valkey; null when Valkey could not be read.
   */
  processes?: () => Promise<ProcessFleet | null>;
  /*
   * The connected global probes and the release each last reported
   * (#12772); null when they could not be read.
   */
  globalProbeReleases?: () => Promise<InstallationHealthGlobalProbeReleases | null>;
  // How long each queue's oldest job has waited, every queue (#12931).
  queueWaits?: () => Promise<Array<QueueWaitReading>>;
  latestVersion: () => Promise<string | null>;
  /*
   * What lies between this version and the latest (#12885): the breaking
   * changes, a security advisory, how long a newer release has been out.
   * Null when the update check is off, on OneUptime Cloud, or there is no
   * update.
   */
  update?: () => Promise<InstallationHealthUpdate | null>;
  serverSetup: () => Promise<ServerSetupChecklistAnswer>;
  // Which products the server switches off (#7481): what Settings > Products reads.
  serverProducts: () => Promise<ServerProductsAnswer>;
  /*
   * Whether the Enterprise Edition's scheduled backups are on (#12897), so
   * `npm start` schedules no `npm run backup` beside them.
   */
  areScheduledBackupsOn?: () => Promise<boolean>;
  /*
   * The global probes that are behind (#9488, #9499): what Health > Global
   * Probes reads.
   */
  globalProbesBehind: () => Promise<Array<InstallationHealthProbeBehind>>;
  /*
   * The global probes that stopped reporting, with what they leave of
   * their monitors, and those that report (#12953).
   */
  globalProbesDisconnected?: () => Promise<GlobalProbesDisconnected>;
  /*
   * The global Runners, each one's last heartbeat, and when silence starts
   * (#12963): what Settings > Global Runners lists.
   */
  globalRunners?: () => Promise<GlobalRunnerHeartbeats | null>;
  /*
   * The App replicas in an episode of refusing the probes their work
   * (#11323), from the view every replica writes to Valkey; null when it
   * could not be read.
   */
  probeWorkRefusals: () => Promise<ProbeWorkRefusals | null>;
  /*
   * The telemetry the processes that take it refuse now for the telemetry
   * queue's sake (#12764), from what each writes to Valkey.
   */
  telemetryIngestRefusals?: () => Promise<TelemetryIngestRefusals | null>;
  /*
   * The last write PostgreSQL refused for its full disk, as the processes
   * it refused wrote it to Valkey (#12766); null when there is none.
   */
  postgresDiskFullWrite?: () => Promise<InstallationHealthPostgresDiskFullWrite | null>;
  /*
   * The clocks of the datastores asked for - those that answer - against
   * this app's (#12781). Null when they could not be read.
   */
  clockReadings?: (
    sources: Array<ClockSource>,
  ) => Promise<Array<ClockReading> | null>;
  /*
   * The live updates connections every App server refused in the last hour
   * (#12776), from the counts each writes to Valkey; null when they could
   * not be read.
   */
  realtimeConnectionErrors?: () => Promise<RealtimeConnectionErrorCounts | null>;
  /*
   * The live updates connections every App server accepted in the last
   * day, by the transport they opened on (#12976); null when they could
   * not be read.
   */
  realtimeTransports?: () => Promise<RealtimeTransportCounts | null>;
  /*
   * What the last address check found, while it is fresh (#12976): never a
   * new check. Null when none ran in the last day.
   */
  addressCheck?: () => Promise<AddressCheckResult | null>;
  /*
   * What the last Network check found, while it is fresh (#12778): never a
   * new check. Null when none ran in the last day.
   */
  networkCheck?: () => Promise<NetworkCheckResult | null>;
  probeFleetDiagnostics?: () => Promise<ProbeFleetDiagnosticsSummary | null>;
  sharedVisitorAddresses?: () => Promise<Array<InstallationHealthSharedVisitorAddress> | null>;
  runtimeConfig?: () => Promise<InstallationHealthRuntimeConfig | null>;
  tlsCertificateIssues?: () => Promise<Array<InstallationHealthTlsCertificateIssue> | null>;
  servedCertificate?: () => Promise<ServedCertificateFact | null>;
  uploadedCertificatesExpiring?: () => Promise<Array<InstallationHealthUploadedCertificates> | null>;
  enterpriseLicense?: () => Promise<InstallationHealthEnterpriseLicense | null>;
  extendedSendingChannels?: () => Promise<Array<InstallationHealthExtendedSendingChannel> | null>;
  /*
   * Twilio's callbacks (#12940): those every App server refused in the
   * last day, from Valkey, and the SMS and calls still waiting for theirs,
   * from their logs.
   */
  twilioCallbacks?: () => Promise<InstallationHealthTwilioCallbacks | null>;
  // The custom notification channels that are on, and how their pages go (#12943).
  customChannels?: () => Promise<Array<CustomChannelHealthFact> | null>;
  // How every project's on-call pages went in the last hour (#12948).
  notificationDelivery?: () => Promise<NotificationDeliveryFacts | null>;
}

const MAX_FLEET_PROBES_FOR_DIAGNOSTICS: number = 200;

// The most global Runners the Versions page lists.
const MAX_GLOBAL_RUNNERS_FOR_VERSIONS: number = 200;

// No datastore's version may hold the Versions page up for longer.
const DATASTORE_VERSION_TIMEOUT_MS: number = 5000;
const MS_PER_DAY: number = 24 * 60 * 60 * 1000;

function toValkeyDoctorSnapshot(
  snapshot: ValkeyInfoReading | null,
): InstallationHealthValkeySnapshot | null {
  if (!snapshot) {
    return null;
  }

  return {
    usedMemoryInBytes: snapshot.usedMemoryInBytes,
    maxMemoryInBytes: snapshot.maxMemoryInBytes,
    maxMemoryPolicy: snapshot.maxMemoryPolicy,
    evictedKeys: snapshot.evictedKeys,
    rejectedConnections: snapshot.rejectedConnections,
    // Its run, and what its counters grew by lately (#12769).
    uptimeInSeconds: snapshot.uptimeInSeconds,
    runId: snapshot.runId || null,
    counterWindow: snapshot.counterWindow,
    rdbLastBgsaveStatus: snapshot.rdbLastBgsaveStatus,
    isAofEnabled: snapshot.isAofEnabled,
    aofLastWriteStatus: snapshot.aofLastWriteStatus,
    aofLastBgrewriteStatus: snapshot.aofLastBgrewriteStatus,
  };
}

/*
 * Per-replica diagnostics for the installation's connected global probes.
 * Customer custom probes (`isGlobalProbe: false`) belong to their projects
 * and are never listed on Admin Health > Global Probes (`/admin/health/probes`),
 * so filtering by `isGlobalProbe: true` prevents tenant probe noise from
 * flooding the master admin dashboard or crowding global probes out of the
 * 200-probe query cap (#13012).
 */
export async function readProbeFleetDiagnostics(): Promise<ProbeFleetDiagnosticsSummary | null> {
  if (!PostgresAppInstance.getDataSource() || !Redis.isConnected()) {
    return null;
  }

  const probes: Array<Probe> = await ProbeService.findBy({
    query: {
      isGlobalProbe: true,
      connectionStatus: ProbeConnectionStatus.Connected,
    },
    select: {
      _id: true,
      name: true,
    },
    limit: MAX_FLEET_PROBES_FOR_DIAGNOSTICS,
    skip: 0,
    props: {
      isRoot: true,
    },
  });

  if (probes.length === 0) {
    return {
      probes: [],
      totalReplicaCount: 0,
      unhealthyReplicaCount: 0,
      issueCountsByKind: {},
    };
  }

  return await ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics(
    probes
      .filter((probe: Probe): boolean => {
        return Boolean(probe.id);
      })
      .map((probe: Probe): FleetProbeDescriptor => {
        return {
          id: probe.id!,
          name: probe.name,
        };
      }),
  );
}

/*
 * The release a global probe last reported, as Health > Global Probes
 * shows it: Probe.reportedVersion's release, falling back to
 * Probe.probeVersion for a probe from before 17.1.0.
 */
function getProbeRelease(probe: Probe): string | null {
  const reported: string =
    typeof probe.reportedVersion === "string"
      ? probe.reportedVersion.trim()
      : "";

  if (reported) {
    return ProbeReportedVersionUtil.getRelease(reported) || reported;
  }

  return probe.probeVersion?.toString()?.trim() || null;
}

/*
 * The connected global probes and the release each last reported (#12772),
 * at most MAX_FLEET_PROBES_FOR_DIAGNOSTICS, for the finding that says one
 * runs another release than this server. Null without PostgreSQL.
 */
export async function readGlobalProbeReleases(): Promise<InstallationHealthGlobalProbeReleases | null> {
  if (!PostgresAppInstance.getDataSource()) {
    return null;
  }

  const probes: Array<Probe> = await ProbeService.findBy({
    query: {
      isGlobalProbe: true,
      connectionStatus: ProbeConnectionStatus.Connected,
    },
    select: {
      _id: true,
      name: true,
      reportedVersion: true,
      probeVersion: true,
    },
    limit: MAX_FLEET_PROBES_FOR_DIAGNOSTICS,
    skip: 0,
    props: {
      isRoot: true,
    },
  });

  return {
    checkedAt: OneUptimeDate.getCurrentDate().toISOString(),
    installKind: getServerInstallKind(process.env).toString(),
    probes: probes
      .filter((probe: Probe): boolean => {
        return Boolean(probe.id);
      })
      .map(
        (
          probe: Probe,
        ): { probeId: string; name: string; version: string | null } => {
          return {
            probeId: probe.id!.toString(),
            name: probe.name?.trim() || probe.id!.toString(),
            version: getProbeRelease(probe),
          };
        },
      ),
  };
}

/*
 * Every global probe, connected or not, with the release it last reported
 * and, for the connected ones, each replica's (ProbeReplicaDiagnostics).
 * Null without PostgreSQL.
 */
async function readGlobalProbeVersions(): Promise<Array<ComponentProbeVersion> | null> {
  if (!PostgresAppInstance.getDataSource()) {
    return null;
  }

  const probes: Array<Probe> = await ProbeService.findBy({
    query: {
      isGlobalProbe: true,
    },
    select: {
      _id: true,
      name: true,
      reportedVersion: true,
      probeVersion: true,
      connectionStatus: true,
    },
    limit: MAX_FLEET_PROBES_FOR_DIAGNOSTICS,
    skip: 0,
    props: {
      isRoot: true,
    },
  });
  const connected: Array<Probe> = probes.filter((probe: Probe): boolean => {
    return (
      Boolean(probe.id) &&
      probe.connectionStatus === ProbeConnectionStatus.Connected
    );
  });
  const diagnostics: ProbeFleetDiagnosticsSummary | null =
    Redis.isConnected() && connected.length > 0
      ? await readOr<ProbeFleetDiagnosticsSummary | null>(
          (): Promise<ProbeFleetDiagnosticsSummary> => {
            return ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics(
              connected.map(
                (probe: Probe): { id: ObjectID; name?: string | undefined } => {
                  return { id: probe.id!, name: probe.name };
                },
              ),
            );
          },
          null,
          "the global probes' replicas for the versions",
        )
      : null;
  const replicasOf: Map<string, Array<ComponentProbeReplicaVersion>> = new Map<
    string,
    Array<ComponentProbeReplicaVersion>
  >();

  for (const probe of diagnostics?.probes || []) {
    replicasOf.set(
      probe.probeId,
      probe.replicas.map(
        (replica: ProbeReplicaDiagnostics): ComponentProbeReplicaVersion => {
          return {
            hostname: replica.hostname,
            version: replica.reportedVersion
              ? ProbeReportedVersionUtil.getRelease(replica.reportedVersion) ||
                replica.reportedVersion
              : null,
          };
        },
      ),
    );
  }

  return probes
    .filter((probe: Probe): boolean => {
      return Boolean(probe.id);
    })
    .map((probe: Probe): ComponentProbeVersion => {
      const id: string = probe.id!.toString();

      return {
        id: id,
        name: probe.name?.trim() || id,
        version: getProbeRelease(probe),
        isConnected: probe.connectionStatus === ProbeConnectionStatus.Connected,
        replicas: replicasOf.get(id) || [],
      };
    })
    .sort((a: ComponentProbeVersion, b: ComponentProbeVersion): number => {
      return a.name.localeCompare(b.name);
    });
}

// Every global Runner, with the release it last reported. Null without PostgreSQL.
async function readGlobalRunnerVersions(): Promise<Array<ComponentRunnerVersion> | null> {
  if (!PostgresAppInstance.getDataSource()) {
    return null;
  }

  const runners: Array<Runner> = await RunnerService.findBy({
    query: {
      projectId: new IsNull(),
      isGlobalRunner: true,
    },
    select: {
      _id: true,
      name: true,
      agentVersion: true,
      connectionStatus: true,
    },
    limit: MAX_GLOBAL_RUNNERS_FOR_VERSIONS,
    skip: 0,
    props: {
      isRoot: true,
    },
  });

  return runners
    .filter((runner: Runner): boolean => {
      return Boolean(runner.id);
    })
    .map((runner: Runner): ComponentRunnerVersion => {
      const id: string = runner.id!.toString();

      return {
        id: id,
        name: runner.name?.trim() || id,
        version: runner.agentVersion?.toString()?.trim() || null,
        isConnected:
          runner.connectionStatus === RunnerConnectionStatus.Connected,
      };
    })
    .sort((a: ComponentRunnerVersion, b: ComponentRunnerVersion): number => {
      return a.name.localeCompare(b.name);
    });
}

// A datastore's version within DATASTORE_VERSION_TIMEOUT_MS; null when it does not answer.
async function readDatastoreVersion(
  name: string,
  read: () => Promise<string | null>,
): Promise<ComponentDatastoreVersion> {
  let timer: ReturnType<typeof setTimeout> | null = null;

  const version: string | null = await readOr<string | null>(
    (): Promise<string | null> => {
      return Promise.race([
        read(),
        new Promise<string | null>((resolve: (value: null) => void) => {
          timer = setTimeout(() => {
            resolve(null);
          }, DATASTORE_VERSION_TIMEOUT_MS);
        }),
      ]);
    },
    null,
    `${name}'s version`,
  );

  if (timer) {
    clearTimeout(timer);
  }

  return {
    name: name,
    version: version ? String(version).trim().slice(0, 100) || null : null,
  };
}

// PostgreSQL, ClickHouse and Valkey, each with the version it says.
async function readDatastoreVersions(): Promise<
  Array<ComponentDatastoreVersion>
> {
  return await Promise.all([
    readDatastoreVersion("PostgreSQL", async (): Promise<string | null> => {
      const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
        PostgresAppInstance.getDataSource();

      if (!dataSource) {
        return null;
      }

      const rows: Array<{ server_version: string }> = await dataSource.query(
        "SHOW server_version",
      );

      return rows?.[0]?.server_version || null;
    }),
    readDatastoreVersion("ClickHouse", async (): Promise<string | null> => {
      const client: ReturnType<typeof ClickhouseAppInstance.getDataSource> =
        ClickhouseAppInstance.getDataSource();

      if (!client) {
        return null;
      }

      const result: ClickhouseJsonResult = (await (
        await client.query({
          query: "SELECT version() AS version",
          format: "JSON",
        })
      ).json()) as ClickhouseJsonResult;
      const version: unknown = result.data?.[0]?.["version"];

      return typeof version === "string" ? version : null;
    }),
    readDatastoreVersion("Valkey", async (): Promise<string | null> => {
      const client: ReturnType<typeof Redis.getClient> = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return null;
      }

      const info: Record<string, string> = parseRedisInfo(
        await client.info("server"),
      );

      // Valkey says its own, and Redis's it is compatible with.
      return info["valkey_version"] || info["redis_version"] || null;
    }),
  ]);
}

/*
 * What OneUptime Health > Versions shows (#12772): this server, every
 * server process, every global probe and its replicas, every global
 * Runner, and each datastore with its version.
 */
export async function readInstallationVersions(): Promise<InstallationVersions> {
  const [processes, globalProbes, globalRunners, datastores]: [
    ProcessFleet | null,
    Array<ComponentProbeVersion> | null,
    Array<ComponentRunnerVersion> | null,
    Array<ComponentDatastoreVersion>,
  ] = await Promise.all([
    Redis.isConnected()
      ? readOr<ProcessFleet | null>(
          (): Promise<ProcessFleet | null> => {
            return ProcessRegistry.read();
          },
          null,
          "the server's processes for the versions",
        )
      : Promise.resolve(null),
    readOr<Array<ComponentProbeVersion> | null>(
      readGlobalProbeVersions,
      null,
      "the global probes for the versions",
    ),
    readOr<Array<ComponentRunnerVersion> | null>(
      readGlobalRunnerVersions,
      null,
      "the global Runners for the versions",
    ),
    readDatastoreVersions(),
  ]);

  return {
    checkedAt: OneUptimeDate.getCurrentDate().toISOString(),
    installKind: getServerInstallKind(process.env).toString(),
    server: {
      version: AppVersion,
      build: GitSha && GitSha !== "unknown" ? GitSha : null,
      edition: getSupportBundleEdition(),
    },
    processes: processes
      ? processes.running.map(
          (view: ProcessRunning): ComponentProcessVersion => {
            return {
              role: view.role,
              hostname: view.hostname,
              version: view.version,
              build: view.build || null,
              startedAt: view.startedAt,
            };
          },
        )
      : null,
    globalProbes: globalProbes,
    globalRunners: globalRunners,
    datastores: datastores,
  };
}

/*
 * Every global probe, connected or not, as Health > Fleet lists it
 * (#12966): what its status is read from, the release it last reported,
 * and - for the connected ones - its replicas that report, how busy they
 * are and the autoscaler the Helm chart runs them with
 * (InstallationFleetUtil.getProbeReplicas). Null without PostgreSQL.
 */
async function readGlobalProbeFleet(): Promise<Array<FleetGlobalProbe> | null> {
  if (!PostgresAppInstance.getDataSource()) {
    return null;
  }

  const probes: Array<Probe> = await ProbeService.findBy({
    query: {
      isGlobalProbe: true,
    },
    select: {
      _id: true,
      name: true,
      reportedVersion: true,
      probeVersion: true,
      connectionStatus: true,
      lastAlive: true,
      checksLateSince: true,
      checksLastLateAt: true,
      checksLastLateDueAt: true,
      devicePollsLateSince: true,
      devicePollsLastLateAt: true,
      devicePollsLastLateDueAt: true,
    },
    limit: MAX_FLEET_PROBES_FOR_DIAGNOSTICS,
    skip: 0,
    props: {
      isRoot: true,
    },
  });
  const connected: Array<Probe> = probes.filter((probe: Probe): boolean => {
    return (
      Boolean(probe.id) &&
      probe.connectionStatus === ProbeConnectionStatus.Connected
    );
  });
  const diagnostics: ProbeFleetDiagnosticsSummary | null =
    Redis.isConnected() && connected.length > 0
      ? await readOr<ProbeFleetDiagnosticsSummary | null>(
          (): Promise<ProbeFleetDiagnosticsSummary> => {
            return ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics(
              connected.map(
                (probe: Probe): { id: ObjectID; name?: string | undefined } => {
                  return { id: probe.id!, name: probe.name };
                },
              ),
            );
          },
          null,
          "the global probes' replicas for the fleet",
        )
      : null;
  const replicasOf: Map<string, Array<ProbeReplicaDiagnostics>> = new Map<
    string,
    Array<ProbeReplicaDiagnostics>
  >();

  for (const probe of diagnostics?.probes || []) {
    replicasOf.set(probe.probeId, probe.replicas);
  }

  const now: Date = OneUptimeDate.getCurrentDate();

  return probes
    .filter((probe: Probe): boolean => {
      return Boolean(probe.id);
    })
    .map((probe: Probe): FleetGlobalProbe => {
      const id: string = probe.id!.toString();

      return {
        id: id,
        name: probe.name?.trim() || id,
        lastAlive: toIsoOrNull(probe.lastAlive),
        checksLateSince: toIsoOrNull(probe.checksLateSince),
        checksLastLateAt: toIsoOrNull(probe.checksLastLateAt),
        checksLastLateDueAt: toIsoOrNull(probe.checksLastLateDueAt),
        devicePollsLateSince: toIsoOrNull(probe.devicePollsLateSince),
        devicePollsLastLateAt: toIsoOrNull(probe.devicePollsLastLateAt),
        devicePollsLastLateDueAt: toIsoOrNull(probe.devicePollsLastLateDueAt),
        version: getProbeRelease(probe),
        ...InstallationFleetUtil.getProbeReplicas(
          replicasOf.get(id) || [],
          now,
        ),
      };
    })
    .sort((a: FleetGlobalProbe, b: FleetGlobalProbe): number => {
      return a.name.localeCompare(b.name);
    });
}

/*
 * Every global Runner as Health > Fleet lists it (#12966): its last
 * heartbeat as OneUptime Health's finding reads it
 * (GlobalRunnerHeartbeatsReader: none while Runbooks and Code are both
 * switched off, as no work runs on one), and its release as Health >
 * Versions reads it. Null without PostgreSQL.
 */
async function readGlobalRunnerFleet(): Promise<Array<FleetGlobalRunner> | null> {
  if (!PostgresAppInstance.getDataSource()) {
    return null;
  }

  const [heartbeats, versions]: [
    GlobalRunnerHeartbeats,
    Array<ComponentRunnerVersion> | null,
  ] = await Promise.all([
    GlobalRunnerHeartbeatsReader.read(),
    // A release that cannot be read leaves the Runner listed, with none.
    readOr<Array<ComponentRunnerVersion> | null>(
      readGlobalRunnerVersions,
      null,
      "the global Runners' releases for the fleet",
    ),
  ]);

  return InstallationFleetUtil.getGlobalRunners({
    heartbeats: heartbeats,
    versions: versions,
  });
}

/*
 * What OneUptime Health > Fleet shows (#12966): every global probe and
 * global Runner, each read on its own, so one that cannot be read leaves
 * the other listed.
 */
export async function readInstallationFleet(): Promise<InstallationFleet> {
  const [globalProbes, globalRunners]: [
    Array<FleetGlobalProbe> | null,
    Array<FleetGlobalRunner> | null,
  ] = await Promise.all([
    readOr<Array<FleetGlobalProbe> | null>(
      readGlobalProbeFleet,
      null,
      "the global probes for the fleet",
    ),
    readOr<Array<FleetGlobalRunner> | null>(
      readGlobalRunnerFleet,
      null,
      "the global Runners for the fleet",
    ),
  ]);

  return {
    checkedAt: OneUptimeDate.getCurrentDate().toISOString(),
    installKind: getServerInstallKind(process.env).toString(),
    serverVersion: AppVersion,
    globalProbes: globalProbes,
    globalRunners: globalRunners,
  };
}

async function readTlsCertificateExpirySummary(): Promise<TlsCertificateExpirySummary | null> {
  if (!PostgresAppInstance.getDataSource()) {
    return null;
  }

  return await GreenlockUtil.getTlsCertificateExpirySummary();
}

/*
 * Every project's custom domains' certificates, counted for Admin > Health
 * > Network & domains (#12982): read from every certificate OneUptime got,
 * never from HOST's alone, with the uploaded ones that expire within the
 * same days. Counts only: each domain is its project's, whose Setup health
 * says what is wrong with it (#13012). Null when they cannot be read.
 */
export async function readCustomDomainCertificateCounts(): Promise<NetworkPageCustomDomainCertificates | null> {
  const summary: TlsCertificateExpirySummary | null =
    await readTlsCertificateExpirySummary();

  if (!summary) {
    return null;
  }

  const uploadedExpiring: Array<UploadedCertificateOfDomain> =
    await UploadedCertificateExpiry.findExpiringBy(
      new Date(
        summary.checkedAt.getTime() + summary.warningThresholdDays * MS_PER_DAY,
      ),
    );

  return NetworkPageUtil.countCustomDomainCertificates({
    certificates: [
      ...summary.expired,
      ...summary.repeatedFailures,
      ...summary.expiringSoon,
    ],
    uploadedExpiring: uploadedExpiring.length,
  });
}

/*
 * Only the installation's own primary HOST TLS certificate belongs on the
 * master admin health dashboard (`What needs attention` / `/admin/settings/host`).
 * Customer custom domain certificates (status pages, dashboards, forms) and
 * orphaned certificates from deleted resources belong to their projects and
 * resources, never to master admin server health (#13012).
 */
export async function readPrimaryHostTlsCertificateIssues(): Promise<Array<InstallationHealthTlsCertificateIssue> | null> {
  if (!PostgresAppInstance.getDataSource()) {
    return null;
  }

  const primaryHostCert: TlsCertificateDiagnosticItem | null =
    await GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic();

  if (!primaryHostCert) {
    // HOST's failed first order: no certificate yet (#12970).
    const notIssued: TlsCertificateNotIssuedItem | null =
      await GreenlockUtil.getPrimaryHostTlsCertificateNotIssued();

    if (!notIssued) {
      return [];
    }

    return [
      {
        domain: notIssued.domain,
        isPrimaryHost: true,
        status: "not_issued",
        daysUntilExpiry: 0,
        recentOrderFailures: notIssued.recentOrderFailures,
        lastOrderError: notIssued.lastOrderError
          ? scrubSecretsFromText(notIssued.lastOrderError)
          : null,
        lastOrderCause: notIssued.lastOrderCause || null,
      },
    ];
  }

  const hasIssue: boolean =
    primaryHostCert.status === "expired" ||
    primaryHostCert.status === "expiring_soon" ||
    primaryHostCert.recentOrderFailures >=
      GreenlockUtil.DEFAULT_REPEATED_FAILURE_THRESHOLD;

  if (!hasIssue) {
    return [];
  }

  return [
    {
      domain: primaryHostCert.domain,
      isPrimaryHost: true,
      status: primaryHostCert.status,
      daysUntilExpiry: primaryHostCert.daysUntilExpiry,
      recentOrderFailures: primaryHostCert.recentOrderFailures,
      lastOrderError: primaryHostCert.lastOrderError
        ? scrubSecretsFromText(primaryHostCert.lastOrderError)
        : null,
      // What OneUptime read in its last failed order, for HOST's fix (#12969).
      lastOrderCause: primaryHostCert.lastOrderCause || null,
    },
  ];
}

function serializeTlsDiagnosticItem(
  item: TlsCertificateDiagnosticItem,
): JSONObject {
  return {
    domain: item.domain,
    isPrimaryHost: item.isPrimaryHost,
    expiresAt: toIsoOrNull(item.expiresAt),
    daysUntilExpiry: item.daysUntilExpiry,
    status: item.status,
    recentOrderFailures: item.recentOrderFailures,
    lastOrderError: item.lastOrderError
      ? scrubSecretsFromText(item.lastOrderError)
      : null,
    lastOrderCause: item.lastOrderCause || null,
    lastOrderFailedAt: toIsoOrNull(item.lastOrderFailedAt || null),
  };
}

function serializeTlsCertificateSummary(
  summary: TlsCertificateExpirySummary | null,
): JSONObject | null {
  if (!summary) {
    return null;
  }

  return {
    checkedAt: toIsoOrNull(summary.checkedAt),
    warningThresholdDays: summary.warningThresholdDays,
    repeatedFailureThreshold: summary.repeatedFailureThreshold,
    totalCertificates: summary.totalCertificates,
    healthyCount: summary.healthyCount,
    expiringSoonCount: summary.expiringSoonCount,
    expiredCount: summary.expiredCount,
    repeatedFailureCount: summary.repeatedFailureCount,
    primaryHostDomain: summary.primaryHostDomain,
    primaryHostCertificate: summary.primaryHostCertificate
      ? serializeTlsDiagnosticItem(summary.primaryHostCertificate)
      : null,
    primaryHostNotIssued: summary.primaryHostNotIssued
      ? {
          domain: summary.primaryHostNotIssued.domain,
          recentOrderFailures: summary.primaryHostNotIssued.recentOrderFailures,
          lastOrderError: summary.primaryHostNotIssued.lastOrderError
            ? scrubSecretsFromText(summary.primaryHostNotIssued.lastOrderError)
            : null,
          lastOrderCause: summary.primaryHostNotIssued.lastOrderCause || null,
          lastOrderFailedAt: toIsoOrNull(
            summary.primaryHostNotIssued.lastOrderFailedAt || null,
          ),
        }
      : null,
    expired: summary.expired.map(serializeTlsDiagnosticItem),
    expiringSoon: summary.expiringSoon.map(serializeTlsDiagnosticItem),
    repeatedFailures: summary.repeatedFailures.map(serializeTlsDiagnosticItem),
  };
}

export function getRedactedConfigWarnings(
  warnings: ReadonlyArray<EnvironmentConfigWarning> = getEnvironmentConfigWarnings(),
): JSONArray {
  return warnings.map((warning: EnvironmentConfigWarning): JSONObject => {
    const isSecretVar: boolean =
      !SECRET_KEY_PATTERN_EXCEPTIONS.has(warning.envVar) &&
      SECRET_KEY_PATTERN.test(warning.envVar);

    return {
      envVar: warning.envVar,
      rawValue: isSecretVar
        ? "***REDACTED***"
        : scrubSecretsFromText(warning.rawValue),
      fallbackValue: warning.fallbackValue,
      reason: warning.reason,
      message: isSecretVar
        ? `${warning.envVar} has an invalid value; using default.`
        : scrubSecretsFromText(warning.message),
    };
  });
}

function getRedactedPostgresSessionDiagnostics(): JSONObject | null {
  const diagnostics: PostgresSessionDiagnostics | null =
    PostgresAppInstance.getSessionDiagnostics();

  if (!diagnostics) {
    return null;
  }

  return {
    checkedAt: diagnostics.checkedAt,
    lockTimeout: diagnostics.lockTimeout,
    lockTimeoutMs: diagnostics.lockTimeoutMs,
    expectedLockTimeoutMs: diagnostics.expectedLockTimeoutMs,
    lockTimeoutStripped: diagnostics.lockTimeoutStripped,
    jit: diagnostics.jit,
    expectedJitOff: diagnostics.expectedJitOff,
    jitStripped: diagnostics.jitStripped,
    statementTimeout: diagnostics.statementTimeout,
    statementTimeoutMs: diagnostics.statementTimeoutMs,
    expectedStatementTimeoutMs: diagnostics.expectedStatementTimeoutMs,
    statementTimeoutStripped: diagnostics.statementTimeoutStripped,
    startupParametersStripped: diagnostics.startupParametersStripped,
    warnings: diagnostics.warnings.map((warning: string): string => {
      return scrubSecretsFromText(warning);
    }),
    error: diagnostics.error ? scrubSecretsFromText(diagnostics.error) : null,
  };
}

async function getRedactedPostgresReadReplicaDiagnostics(): Promise<JSONObject> {
  const fallbacks: PostgresReadReplicaFallbackStats =
    PostgresAppInstance.getReadReplicaFallbackStats();
  const routing: ReadReplicaRoutingStats = ReadReplicaRouting.getStats();
  let status: PostgresReadReplicaStatus;

  try {
    status = await PostgresAppInstance.checkReadReplicaStatus();
  } catch (err) {
    logger.error("AdminHealth: failed to check Postgres read replica status");
    logger.error(err);
    status = {
      configured: PostgresAppInstance.hasReadReplica(),
      connected: false,
      error: err instanceof Error ? err.message : String(err),
      checkedAt: OneUptimeDate.getCurrentDate().toISOString(),
    };
  }

  return {
    configured: status.configured,
    connected: status.connected,
    checkedAt: status.checkedAt || null,
    error: status.error ? scrubSecretsFromText(status.error) : null,
    fallbacks: {
      fallbackCount: fallbacks.fallbackCount,
      lastError: fallbacks.lastError
        ? scrubSecretsFromText(fallbacks.lastError)
        : null,
      lastFallbackAt: fallbacks.lastFallbackAt,
    },
    /*
     * The API's reads the replica could serve, since this process started:
     * how many it served, and how many the primary did instead and why
     * (ReadReplicaRouting, #12186).
     */
    routing: {
      servedByReplica: routing.servedByReplica,
      keptOnPrimaryForWrites: routing.keptOnPrimaryForWrites,
      keptOnPrimaryForLag: routing.keptOnPrimaryForLag,
      keptOnPrimaryForMarks: routing.keptOnPrimaryForMarks,
    },
  };
}

/*
 * The connected global probes that are behind - their monitors checked, or
 * their network devices polled, later than their interval (#9488, #9499) -
 * by what Probe:UpdateBehind keeps on each (Types/Probe/ProbeBehind). The
 * master admins' notifications read the same (Common's GlobalProbesBehind).
 * One behind on its network devices comes with what it needs to keep up,
 * when OneUptime can tell, so its finding says what to set (#11880); and
 * each with whose settings in config.env it is set by, when Docker Compose
 * runs it, so the finding names that probe's own: probe-2's, not probe-1's.
 */
export async function readGlobalProbesBehind(): Promise<
  Array<InstallationHealthProbeBehind>
> {
  return await GlobalProbesBehind.read({
    withDevicePollCapacity: true,
    withConfigEnvPrefix: true,
  });
}

// The release channel the update check follows: UPDATE_CHANNEL's (#12895).
function followedUpdateChannel(): ReleaseChannel {
  return ReleaseChannelUtil.getFollowed({
    setting: UpdateChannel,
    isSelfHosted: !IsBillingEnabled,
  });
}

/*
 * Twilio's callbacks, as Admin Health, the doctor and the support bundle
 * read them (#12940): why each kind was last refused names no token, and is
 * scrubbed as everything in the bundle is.
 */
export async function readScrubbedTwilioCallbacks(): Promise<InstallationHealthTwilioCallbacks> {
  const callbacks: InstallationHealthTwilioCallbacks =
    await readTwilioCallbacks();

  return {
    ...callbacks,
    kinds: callbacks.kinds
      ? callbacks.kinds.map(
          (kind: TwilioCallbackKindReading): TwilioCallbackKindReading => {
            return {
              ...kind,
              lastRefusalReason: kind.lastRefusalReason
                ? scrubSecretsFromText(kind.lastRefusalReason)
                : null,
            };
          },
        )
      : null,
  };
}

/*
 * Each datastore is asked through the connection this process already holds
 * (no connection: it does not answer), as the support bundle's probes do.
 */
export const DEFAULT_INSTALLATION_HEALTH_READERS: InstallationHealthReaders = {
  isPostgresConnected: async (): Promise<boolean> => {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource) {
      return false;
    }

    await dataSource.query("SELECT 1");
    return true;
  },
  isClickhouseConnected: async (signal?: AbortSignal): Promise<boolean> => {
    const client: ReturnType<typeof ClickhouseAppInstance.getDataSource> =
      ClickhouseAppInstance.getDataSource();

    if (!client) {
      return false;
    }

    /*
     * A query, not ClickHouse's ping, which asks for neither the password
     * nor the database: its error says why ClickHouse does not answer
     * OneUptime (#12767).
     */
    await (
      await client.query({
        query: "SELECT 1",
        format: "JSON",
        ...(signal ? { abort_signal: signal } : {}),
      })
    ).json();

    return true;
  },
  isValkeyConnected: async (): Promise<boolean> => {
    const client: ReturnType<typeof Redis.getClient> = Redis.getClient();

    if (!client) {
      return false;
    }

    return (await client.ping()) === "PONG";
  },
  isQueueValkeySeparate: (): boolean => {
    return Redis.isQueueValkeySeparate();
  },
  isQueueValkeyConnected: async (): Promise<boolean> => {
    return await Redis.checkQueueConnectionStatus();
  },
  // OneUptime's pool, the doctor's own connection, Valkey's last error (#12767).
  ...DEFAULT_DATASTORE_ERROR_READERS,
  valkeyHealth: async (): Promise<InstallationHealthValkeySnapshot | null> => {
    return toValkeyDoctorSnapshot(
      await addValkeyCounterWindow(
        await getRedisInfoSnapshot(),
        ValkeyInstance.Primary,
      ),
    );
  },
  queueValkeyHealth:
    async (): Promise<InstallationHealthValkeySnapshot | null> => {
      return toValkeyDoctorSnapshot(
        await addValkeyCounterWindow(
          await getQueueRedisInfoSnapshot(),
          ValkeyInstance.Queue,
        ),
      );
    },
  postgresHealth: async (
    outsidePool?: PostgresQuery,
  ): Promise<InstallationHealthPostgresSnapshot | null> => {
    const doctorStats: PostgresDoctorHealthSnapshot | null =
      await getPostgresDoctorHealth(outsidePool);
    const sessionDiagnostics: PostgresSessionDiagnostics | null =
      PostgresAppInstance.getSessionDiagnostics();
    const fallbackStats: PostgresReadReplicaFallbackStats =
      PostgresAppInstance.getReadReplicaFallbackStats();
    const replicaStatus: PostgresReadReplicaStatus =
      await PostgresAppInstance.checkReadReplicaStatus();

    return {
      // The queries that failed (#12759): the checks they feed did not run.
      ...(doctorStats && doctorStats.failures.length > 0
        ? { unread: doctorStats.failures }
        : {}),
      totalConnections: doctorStats?.totalConnections ?? null,
      maxConnections: doctorStats?.maxConnections ?? null,
      usableConnections: doctorStats?.usableConnections ?? null,
      lockWaits: doctorStats?.lockWaits ?? null,
      vacuumHolders: doctorStats?.vacuumHolders ?? null,
      bloatedTable: doctorStats?.bloatedTable ?? null,
      maxXidAge: doctorStats?.maxXidAge ?? null,
      maxMultiXactIdAge: doctorStats?.maxMultiXactIdAge ?? null,
      // PostgreSQL's volume, and a slot keeping WAL on it (#12766).
      disk: doctorStats?.disk ?? null,
      idleSlot: doctorStats?.idleSlot ?? null,
      readReplica: replicaStatus.configured
        ? {
            configured: true,
            connected: replicaStatus.connected,
            fallbackCount: fallbackStats.fallbackCount,
            error: replicaStatus.error
              ? scrubSecretsFromText(replicaStatus.error)
              : null,
          }
        : null,
      sessionDiagnostics: sessionDiagnostics
        ? {
            startupParametersStripped:
              sessionDiagnostics.startupParametersStripped,
            lockTimeoutStripped: sessionDiagnostics.lockTimeoutStripped,
            jitStripped: sessionDiagnostics.jitStripped,
            statementTimeoutStripped:
              sessionDiagnostics.statementTimeoutStripped,
          }
        : null,
    };
  },
  clickhouseHealth: async (
    answering?: InstallationHealthClickhouseHealthAnswering,
    signal?: AbortSignal,
  ): Promise<InstallationHealthClickhouseSnapshot | null> => {
    const [doctorStats, isBackpressureActive, insertRefusals]: [
      ClickhouseDoctorHealthSnapshot | null,
      boolean,
      Array<ClickhouseInsertRefusal> | null,
    ] = await Promise.all([
      answering?.isClickhouseConnected !== false &&
      ClickhouseAppInstance.getDataSource()
        ? getClickhouseDoctorHealth({ abortSignal: signal })
        : Promise.resolve(null),
      answering?.isValkeyConnected !== false && Redis.isConnected()
        ? TelemetryInsertBackpressure.isActive()
        : Promise.resolve(false),
      // The inserts ClickHouse refused, as the writers met them (#12765).
      answering?.isValkeyConnected !== false
        ? TelemetryInsertRefusals.read()
        : Promise.resolve(null),
    ]);

    return {
      // The queries that failed (#12759): the checks they feed did not run.
      ...(doctorStats && doctorStats.failures.length > 0
        ? { unread: doctorStats.failures }
        : {}),
      isInsertBackpressureActive: isBackpressureActive,
      failedMutations: doctorStats?.failedMutations ?? null,
      maxPartsPerPartition: doctorStats?.maxPartsPerPartition ?? null,
      replicas: doctorStats?.replication?.replicas ?? null,
      distributionQueue: doctorStats?.replication?.distributionQueue ?? null,
      keeper: doctorStats?.replication?.keeper ?? null,
      insertRefusals: insertRefusals,
      // The telemetry kept past its retention (#12779).
      retention: doctorStats?.retention ?? null,
    };
  },
  datastoreVersions: readHealthDatastoreVersions,
  migrations: (): Promise<JSONObject> => {
    return getMigrationStatus();
  },
  clickhouseDisks: async (
    signal?: AbortSignal,
  ): Promise<InstallationHealthClickhouseDisks> => {
    // Every replica that answers: one that does not is named, not a hidden disk (#12759).
    const read: ClickhouseAnsweringDiskSnapshots =
      await getClickhouseDiskSnapshotsOfAnsweringReplicas({
        abortSignal: signal,
      });
    // When each fills (#12799): read beside the disks, never in place of them.
    const outlooks: Map<string, ClickhouseDiskOutlook> =
      await readClickhouseDiskOutlooks({
        disks: read.disks,
        now: new Date(),
        waitMs: CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT_MS,
      });

    return {
      disks: read.disks.map(
        (disk: {
          host: string;
          diskName: string;
          freeInBytes: number;
          totalInBytes: number;
        }): InstallationHealthFacts["clickhouseDisks"][number] => {
          return {
            name: [disk.host, disk.diskName].filter(Boolean).join(" "),
            freeInBytes: disk.freeInBytes,
            totalInBytes: disk.totalInBytes,
            forecast:
              outlooks.get(getClickhouseDiskScope(disk.host, disk.diskName))
                ?.forecast ?? null,
          };
        },
      ),
      unansweredReplicas: read.unansweredReplicas,
    };
  },
  queues: (): Promise<JSONArray> => {
    return getQueueStats();
  },
  receivingHistory: (): Promise<ReceivingHistory | null> => {
    return readReceivingHistory({ days: RECEIVING_FINDING_DAYS });
  },
  queueWorkers: (): InstallationHealthQueueWorkers => {
    return readQueueWorkersContext();
  },
  // As the Admin Dashboard is told: whether the Enterprise module loaded.
  isEnterpriseEdition: (): boolean => {
    return EnterpriseEdition.isLoaded();
  },
  ownChecks: (): Promise<InstallationHealthOwnChecks | null> => {
    return OwnCheckRuns.getOwnChecks();
  },
  scheduledJobs: (): Promise<InstallationHealthScheduledJobs | null> => {
    return readScheduledJobsVerdict();
  },
  selfHeartbeat: (): Promise<InstallationHealthSelfHeartbeat | null> => {
    return SelfHeartbeat.getSelfHeartbeat();
  },
  hostChecks: (): Promise<Array<HostChecksFact>> => {
    return HostChecksStore.readFacts(OneUptimeDate.getCurrentDate());
  },
  processes: (): Promise<ProcessFleet | null> => {
    return ProcessRegistry.read();
  },
  queueWaits: (): Promise<Array<QueueWaitReading>> => {
    return readQueueWaits(Date.now(), SUPPORT_QUEUE_NAMES);
  },
  latestVersion: async (): Promise<string | null> => {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: { latestReleaseVersion: true, latestReleaseChannel: true },
      props: { isRoot: true },
    });

    // The newest release of the channel this installation follows (#12895).
    return ReleaseChannelUtil.getLatestVersion({
      followed: followedUpdateChannel(),
      storedChannel: config?.latestReleaseChannel,
      storedVersion: config?.latestReleaseVersion,
    });
  },
  update: async (): Promise<InstallationHealthUpdate | null> => {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        latestReleaseVersion: true,
        latestReleasePublishedAt: true,
        latestReleaseChannel: true,
        securityAdvisories: true,
        newerReleases: true,
      },
      props: { isRoot: true },
    });

    // As the update notice reads it: nothing when the check is off.
    return UpdateAvailableHealthUtil.fromUpdateStatus(
      SecurityAdvisoryMatcher.buildUpdateStatus({
        currentVersion: AppVersion,
        isUpdateCheckDisabled: DisableUpdateCheck,
        isSelfHosted: !IsBillingEnabled,
        latestVersion: config?.latestReleaseVersion,
        latestVersionPublishedAt: config?.latestReleasePublishedAt,
        latestVersionCheckedAt: null,
        channel: followedUpdateChannel(),
        latestVersionChannel: config?.latestReleaseChannel,
        advisories: config?.securityAdvisories,
        advisoriesCheckedAt: null,
        newerReleases: config?.newerReleases,
        lastCheckAttemptedAt: null,
        lastCheckFailure: null,
      }),
      OneUptimeDate.getCurrentDate(),
    );
  },
  serverSetup: async (): Promise<ServerSetupChecklistAnswer> => {
    /*
     * What each provider said reaches Admin Health, `npm run doctor` and
     * the support bundle scrubbed, as everything in the bundle is (#12942).
     */
    return InstallationHealthSetupReason.withScrubbedReasons(
      await ServerSetupChecklist.getAnswer(),
      scrubSecretsFromText,
    );
  },
  serverProducts: (): Promise<ServerProductsAnswer> => {
    return ServerProducts.getAnswer();
  },
  areScheduledBackupsOn: (): Promise<boolean> => {
    return EnterpriseBackupSchedule.isOn();
  },
  globalProbesBehind: (): Promise<Array<InstallationHealthProbeBehind>> => {
    return readGlobalProbesBehind();
  },
  globalProbesDisconnected: (): Promise<GlobalProbesDisconnected> => {
    return GlobalProbesDisconnectedReader.read();
  },
  globalRunners: (): Promise<GlobalRunnerHeartbeats | null> => {
    return GlobalRunnerHeartbeatsReader.read();
  },
  globalProbeReleases:
    (): Promise<InstallationHealthGlobalProbeReleases | null> => {
      return readGlobalProbeReleases();
    },
  probeWorkRefusals: (): Promise<ProbeWorkRefusals | null> => {
    return ProbeSchedulingFleetMetrics.readWorkRefusals();
  },
  telemetryIngestRefusals: (): Promise<TelemetryIngestRefusals | null> => {
    return readTelemetryIngestRefusals();
  },
  postgresDiskFullWrite:
    (): Promise<InstallationHealthPostgresDiskFullWrite | null> => {
      return PostgresDiskFullWrites.read();
    },
  clockReadings: (
    sources: Array<ClockSource>,
  ): Promise<Array<ClockReading> | null> => {
    return readClockReadings({ sources: sources });
  },
  realtimeConnectionErrors:
    (): Promise<RealtimeConnectionErrorCounts | null> => {
      return RealtimeConnectionErrors.read();
    },
  realtimeTransports: (): Promise<RealtimeTransportCounts | null> => {
    return RealtimeTransports.read();
  },
  addressCheck: (): Promise<AddressCheckResult | null> => {
    return AddressCheckStore.read();
  },
  networkCheck: (): Promise<NetworkCheckResult | null> => {
    return NetworkCheckStore.read();
  },
  probeFleetDiagnostics:
    async (): Promise<ProbeFleetDiagnosticsSummary | null> => {
      return await readProbeFleetDiagnostics();
    },
  sharedVisitorAddresses:
    async (): Promise<Array<InstallationHealthSharedVisitorAddress> | null> => {
      const report: SharedVisitorAddressesReport =
        await getSharedVisitorAddresses();

      if (!report.checked) {
        return null;
      }

      return report.addresses.map(
        (
          entry: SharedVisitorAddress,
        ): InstallationHealthSharedVisitorAddress => {
          return {
            address: entry.address,
            people: entry.people,
          };
        },
      );
    },
  runtimeConfig: async (): Promise<InstallationHealthRuntimeConfig | null> => {
    const nodeEnv: string = (process.env["NODE_ENV"] || "")
      .trim()
      .toLowerCase();

    return {
      isTlsVerifyDisabled: process.env["NODE_TLS_REJECT_UNAUTHORIZED"] === "0",
      // The certificate authorities of your own it trusts, read as Node.js reads them (#12974).
      trustedCaCertificates: TrustedCaCertificates.readForHealth(),
      // PostgreSQL over TLS, its certificate not checked (#12856).
      isDatabaseTlsUnverified:
        ShouldDatabaseSslEnable && !DatabaseRejectUnauthorized,
      isEncryptionSecretShipped: IsEncryptionSecretInsecure,
      // What the app says once at boot of its secrets and incoming email (#12774).
      ...readBootWarningFacts(),
      // What the Helm chart found wrong with its values as it rendered (#12860): read live, never throws.
      chartFindings: await readChartFindings(),
      // As the inserts read it: on Docker Compose and on Helm alike.
      isTelemetryFireAndForget: !shouldWaitForAsyncInsert(),
      // Read live, never throws: a check it cannot read is "unknown" (#12874).
      encryptionKeyCheck: EncryptionKeyCheck.toHealthAnswer(
        await InstanceEncryptionKeyCheckService.readForHealth(),
      ),
      isDevelopment:
        IsDevelopment ||
        IsTest ||
        nodeEnv === "development" ||
        nodeEnv === "test",
      invalidEnvVars: getEnvironmentConfigWarnings().map(
        (warning: EnvironmentConfigWarning): string => {
          return warning.envVar;
        },
      ),
    };
  },
  tlsCertificateIssues:
    async (): Promise<Array<InstallationHealthTlsCertificateIssue> | null> => {
      return await readPrimaryHostTlsCertificateIssues();
    },
  /*
   * The certificate people get at HOST, read from this server (#12970):
   * null over plain HTTP.
   */
  servedCertificate: async (): Promise<ServedCertificateFact | null> => {
    return await ServedCertificate.check();
  },
  // Uploaded certificates expiring within two weeks, by project (#12972).
  uploadedCertificatesExpiring:
    async (): Promise<Array<InstallationHealthUploadedCertificates> | null> => {
      const projects: Array<UploadedCertificatesOfProject> =
        await UploadedCertificateExpiry.findExpiringByProject(
          new Date(
            OneUptimeDate.getCurrentDate().getTime() +
              UPLOADED_CERTIFICATE_ADMIN_WARNING_DAYS * MS_PER_DAY,
          ),
        );

      return projects.map(
        (
          project: UploadedCertificatesOfProject,
        ): InstallationHealthUploadedCertificates => {
          return {
            projectId: project.projectId,
            projectName: project.projectName,
            domains: project.certificates.map(
              (certificate: UploadedCertificateOfDomain): string => {
                return certificate.domain;
              },
            ),
          };
        },
      );
    },
  enterpriseLicense:
    async (): Promise<InstallationHealthEnterpriseLicense | null> => {
      if (!EnterpriseEdition.isLoaded()) {
        return null;
      }

      const snapshot: EnterpriseLicenseSnapshot | null =
        await EnterpriseEdition.getLicenseSnapshot();

      if (!snapshot) {
        return null;
      }

      const nowMs: number = OneUptimeDate.getCurrentDate().getTime();
      const targetDate: Date | undefined =
        snapshot.status === "grace" ? snapshot.graceEndsAt : snapshot.expiresAt;
      const daysUntilExpiry: number | null = targetDate
        ? Math.floor((targetDate.getTime() - nowMs) / MS_PER_DAY)
        : null;

      return {
        isEnterpriseLoaded: true,
        isBillingEnabled: IsBillingEnabled,
        status: snapshot.status,
        graceReason: snapshot.graceReason || null,
        expiresAt: toIsoOrNull(snapshot.expiresAt || null),
        graceEndsAt: toIsoOrNull(snapshot.graceEndsAt || null),
        daysUntilExpiry: daysUntilExpiry,
      };
    },
  extendedSendingChannels:
    async (): Promise<Array<InstallationHealthExtendedSendingChannel> | null> => {
      const statuses: Array<ServerExtendedChannelHealthStatus> =
        await ServerSendingStatus.getExtendedChannelStatuses();

      return statuses.map(
        (
          entry: ServerExtendedChannelHealthStatus,
        ): InstallationHealthExtendedSendingChannel => {
          return {
            channel: entry.channel,
            state: entry.state,
            lastFailure: entry.lastFailure
              ? scrubSecretsFromText(entry.lastFailure)
              : null,
            // Since when it fails, for Admin Health and the doctor (#12951).
            failingSince: entry.failingSince,
            // Refused when its credentials were last checked (#12949).
            isCredentialsRefused: entry.isCredentialsRefused === true,
            credentialsCheckedAt: entry.credentialsCheckedAt || null,
          };
        },
      );
    },
  twilioCallbacks: (): Promise<InstallationHealthTwilioCallbacks | null> => {
    return readScrubbedTwilioCallbacks();
  },
  customChannels: async (): Promise<Array<CustomChannelHealthFact> | null> => {
    return await CustomChannelHealthReader.readChannelsThatAreOn();
  },
  notificationDelivery: (): Promise<NotificationDeliveryFacts | null> => {
    return readDeliveryFacts();
  },
};

/*
 * What Admin > Health > Network & domains reads besides the Network check
 * (#12982): the readers What needs attention reads with, so the page says
 * what it says (HOST's certificate alone, #13012), and every project's
 * custom domains counted from all their certificates. Each reads what was
 * last found; none runs a check.
 */
export const NETWORK_PAGE_READERS: NetworkPageReaders = {
  addressCheck: (): Promise<AddressCheckResult | null> => {
    return AddressCheckStore.read();
  },
  servedCertificate: (): Promise<ServedCertificateFact | null> => {
    return ServedCertificate.check();
  },
  visitors: async (): Promise<NetworkPageVisitors | null> => {
    const report: SharedVisitorAddressesReport =
      await getSharedVisitorAddresses();

    return {
      trustedProxyHops: report.trustedProxyHops,
      windowDays: report.windowDays,
      sharedAddresses: report.checked
        ? report.addresses.map(
            (
              entry: SharedVisitorAddress,
            ): InstallationHealthSharedVisitorAddress => {
              return {
                address: entry.address,
                people: entry.people,
              };
            },
          )
        : null,
    };
  },
  customDomainCounts: (): Promise<NetworkPageCustomDomainCounts | null> => {
    return CustomDomainCounts.read();
  },
  customDomainCertificates:
    (): Promise<NetworkPageCustomDomainCertificates | null> => {
      return readCustomDomainCertificateCounts();
    },
  tlsCertificateIssues:
    (): Promise<Array<InstallationHealthTlsCertificateIssue> | null> => {
      return DEFAULT_INSTALLATION_HEALTH_READERS.tlsCertificateIssues!();
    },
};

// A reader that fails answers its fallback: one datastore down must not hide the rest.
async function readOr<T>(
  read: () => Promise<T>,
  fallback: T,
  what: string,
): Promise<T> {
  try {
    return await read();
  } catch (err) {
    logger.error(`AdminHealth: could not read ${what} for the doctor`);
    logger.error(err);
    return fallback;
  }
}

/*
 * The latest failed attempt of a migration that is still pending, from one
 * runner's status (getPostgresMigrationStatus / getDataMigrationStatus).
 */
export function getPendingMigrationFailure(
  status: JSONObject | undefined,
): { name: string; reason: string; at: string | null } | null {
  if (!status) {
    return null;
  }

  const pending: Set<string> = new Set(
    (Array.isArray(status["pendingMigrations"])
      ? (status["pendingMigrations"] as Array<unknown>)
      : []
    ).map((name: unknown): string => {
      return String(name);
    }),
  );
  const failures: Array<unknown> = Array.isArray(status["recentFailures"])
    ? (status["recentFailures"] as Array<unknown>)
    : [];

  for (const failure of failures) {
    const row: JSONObject = (failure || {}) as JSONObject;
    const name: string = String(row["migrationName"] || "");

    if (name && pending.has(name)) {
      return {
        name: name,
        reason:
          String(row["errorMessage"] || "").trim() || "no error was recorded",
        at: typeof row["attemptedAt"] === "string" ? row["attemptedAt"] : null,
      };
    }
  }

  return null;
}

export async function getInstallationHealthFacts(
  readers: InstallationHealthReaders = DEFAULT_INSTALLATION_HEALTH_READERS,
): Promise<InstallationHealthFacts> {
  // The checks that could not run, and why (#12759).
  const reads: InstallationHealthReads = new InstallationHealthReads();
  let isQueueValkeySeparate: boolean = false;

  if (readers.isQueueValkeySeparate) {
    try {
      isQueueValkeySeparate = readers.isQueueValkeySeparate();
    } catch (err) {
      logger.error(
        "AdminHealth: could not check whether Queue Valkey is separate for the doctor",
      );
      logger.error(err);
    }
  }

  /*
   * OneUptime's pool of PostgreSQL connections, and PostgreSQL asked
   * outside it while it is full, beside the pings: why each datastore that
   * does not answer does not (#12767).
   */
  const datastoreErrors: InstallationHealthDatastoreErrors =
    new InstallationHealthDatastoreErrors(readers);

  // Each within the ping deadline: one past it does not answer, said as too slow (#12760).
  const [
    isPostgresConnected,
    isClickhouseConnected,
    isValkeyConnected,
    isQueueValkeyConnected,
  ] = await Promise.all([
    reads.ping({
      check: InstallationHealthCheck.Postgres,
      what: "PostgreSQL",
      read: readers.isPostgresConnected,
    }),
    reads.ping({
      check: InstallationHealthCheck.Clickhouse,
      what: "ClickHouse",
      read: readers.isClickhouseConnected,
    }),
    reads.ping({
      check: InstallationHealthCheck.Valkey,
      what: "Valkey",
      read: readers.isValkeyConnected,
    }),
    isQueueValkeySeparate && readers.isQueueValkeyConnected
      ? reads.ping({
          check: InstallationHealthCheck.QueueValkey,
          what: "Queue Valkey",
          read: readers.isQueueValkeyConnected,
        })
      : Promise.resolve(null),
  ]);

  // Whether the global Runners heartbeat (#12963), in PostgreSQL; read beside the rest.
  const globalRunnersRead: Promise<GlobalRunnerHeartbeats | null> =
    isPostgresConnected && readers.globalRunners
      ? readOr<GlobalRunnerHeartbeats | null>(
          readers.globalRunners,
          null,
          "whether the global Runners heartbeat",
        )
      : Promise.resolve(null);

  await datastoreErrors.afterPings({
    failedPings: reads.getFailedPings(),
    isPostgresConnected: isPostgresConnected,
  });

  const canReadQueues: boolean = isQueueValkeySeparate
    ? isQueueValkeyConnected === true
    : isValkeyConnected;

  // The datastores the readers below need, and whether each answered (#12759).
  const postgres: InstallationHealthDatastore = {
    check: InstallationHealthCheck.Postgres,
    isAnswering: isPostgresConnected,
  };
  const clickhouse: InstallationHealthDatastore = {
    check: InstallationHealthCheck.Clickhouse,
    isAnswering: isClickhouseConnected,
  };
  const valkey: InstallationHealthDatastore = {
    check: InstallationHealthCheck.Valkey,
    isAnswering: isValkeyConnected,
  };
  // The queues' Valkey: the separate one, where VALKEY_QUEUE_HOST sets one.
  const queueValkey: InstallationHealthDatastore = isQueueValkeySeparate
    ? { check: InstallationHealthCheck.QueueValkey, isAnswering: canReadQueues }
    : valkey;

  // Which global probes stopped reporting (#12953), in PostgreSQL; read beside the rest.
  const globalProbesDisconnectedRead: Promise<GlobalProbesDisconnected | null> =
    reads.ask<GlobalProbesDisconnected | null>({
      check: InstallationHealthCheck.GlobalProbes,
      what: "which global probes stopped reporting",
      read: readers.globalProbesDisconnected,
      fallback: null,
      needs: [postgres],
    });

  /*
   * Read beside the others below; null says it could not be read (#12761),
   * as when it did not answer within the read deadline (#12760).
   */
  const receivingHistoryRead: Promise<ReceivingHistory | null | undefined> =
    isPostgresConnected && readers.receivingHistory
      ? reads.fact<ReceivingHistory | null>({
          what: "when OneUptime was not receiving and lost telemetry",
          read: readers.receivingHistory,
          fallback: null,
        })
      : Promise.resolve(undefined);

  // Every process that takes telemetry writes what it refuses in Valkey (#12764).
  const telemetryIngestRefusalsRead: Promise<
    TelemetryIngestRefusals | null | undefined
  > =
    isValkeyConnected && readers.telemetryIngestRefusals
      ? reads.fact<TelemetryIngestRefusals | null>({
          what: "the telemetry OneUptime refuses",
          read: readers.telemetryIngestRefusals,
          fallback: null,
        })
      : Promise.resolve(undefined);

  /*
   * The last write PostgreSQL refused for its full disk (#12766), in
   * Valkey: read whether PostgreSQL answers or not, as it says why it
   * stopped.
   */
  const postgresDiskFullWriteRead: Promise<
    InstallationHealthPostgresDiskFullWrite | null | undefined
  > =
    isValkeyConnected && readers.postgresDiskFullWrite
      ? reads.fact<InstallationHealthPostgresDiskFullWrite | null>({
          what: "the writes PostgreSQL refused for its disk",
          read: readers.postgresDiskFullWrite,
          fallback: null,
        })
      : Promise.resolve(undefined);

  /*
   * The clock of each datastore that answers, against this app's, read
   * beside the others below (#12781).
   */
  const clockSources: Array<ClockSource> = [
    isPostgresConnected ? ClockSource.Postgres : null,
    isClickhouseConnected ? ClockSource.Clickhouse : null,
    isValkeyConnected ? ClockSource.Valkey : null,
    isQueueValkeySeparate && isQueueValkeyConnected === true
      ? ClockSource.QueueValkey
      : null,
  ].filter((source: ClockSource | null): source is ClockSource => {
    return source !== null;
  });
  const readClocks:
    | ((sources: Array<ClockSource>) => Promise<Array<ClockReading> | null>)
    | undefined = readers.clockReadings;
  const clockReadingsRead: Promise<Array<ClockReading> | null | undefined> =
    readClocks && clockSources.length > 0
      ? reads.fact<Array<ClockReading> | null>({
          what: "the datastores' clocks",
          read: (): Promise<Array<ClockReading> | null> => {
            return readClocks(clockSources);
          },
          fallback: null,
        })
      : Promise.resolve(undefined);

  /*
   * Every App server counts them in Valkey (#12776); read beside the rest,
   * within the read deadline, and named as not checked when they could not
   * be read (#12759, #12760).
   */
  const realtimeConnectionErrorsRead: Promise<RealtimeConnectionErrorCounts | null> =
    reads.ask<RealtimeConnectionErrorCounts | null>({
      check: InstallationHealthCheck.RealtimeConnections,
      what: "the live updates connections refused",
      read: readers.realtimeConnectionErrors,
      fallback: null,
      needs: [valkey],
    });

  /*
   * Which way live updates connected over the last day (#12976), counted in
   * Valkey by every App server, as the refusals above are.
   */
  const realtimeTransportsRead: Promise<RealtimeTransportCounts | null> =
    reads.ask<RealtimeTransportCounts | null>({
      check: InstallationHealthCheck.RealtimeConnections,
      what: "which way live updates connect",
      read: readers.realtimeTransports,
      fallback: null,
      needs: [valkey],
    });

  /*
   * What the last address check found (#12976), kept in Valkey or this
   * process: the proxy it named, whose fix the live updates finding says.
   */
  const addressCheckRead: Promise<AddressCheckResult | null> =
    reads.fact<AddressCheckResult | null>({
      what: "the last address check",
      read: readers.addressCheck,
      fallback: null,
    });

  /*
   * What the last Network check found (#12778), kept in Valkey or this
   * process: a fact, within the read deadline too (#12760).
   */
  const networkCheckRead: Promise<NetworkCheckResult | null> =
    reads.fact<NetworkCheckResult | null>({
      what: "the last Network check",
      read: readers.networkCheck,
      fallback: null,
    });

  /*
   * How every project's on-call pages went in the last hour, counted in
   * Valkey as each was sent (#12948): named as not checked when they could
   * not be read.
   */
  const notificationDeliveryRead: Promise<NotificationDeliveryFacts | null> =
    reads.ask<NotificationDeliveryFacts | null>({
      check: InstallationHealthCheck.NotificationDelivery,
      what: "how notifications were delivered",
      read: readers.notificationDelivery,
      fallback: null,
      needs: [valkey],
    });

  /*
   * Twilio's callbacks refused, from Valkey, and never arriving, from the
   * logs (#12940): a check, named when it could not run (#12759).
   */
  const twilioCallbacksRead: Promise<InstallationHealthTwilioCallbacks | null> =
    reads.ask<InstallationHealthTwilioCallbacks | null>({
      check: InstallationHealthCheck.TwilioCallbacks,
      what: "Twilio's callbacks",
      read: readers.twilioCallbacks,
      fallback: null,
      needs: [postgres],
    });

  /*
   * What the scheduled doctor last reported from the host and the cluster,
   * which PostgreSQL keeps (#12820): a check, named when it could not run,
   * so its findings are never taken for cleared.
   */
  const hostChecksRead: Promise<Array<HostChecksFact> | null> =
    reads.ask<Array<HostChecksFact> | null>({
      check: InstallationHealthCheck.HostChecks,
      what: "the scheduled doctor's last reports",
      read: readers.hostChecks,
      fallback: null,
      needs: [postgres],
    });

  /*
   * The version each datastore that answered runs (#12893), read beside the
   * rest, within the read deadline (#12760).
   */
  const datastoreVersionsRead: Promise<InstallationHealthDatastoreVersions | null> =
    readers.datastoreVersions &&
    (isPostgresConnected || isClickhouseConnected || isValkeyConnected)
      ? reads.fact<InstallationHealthDatastoreVersions | null>({
          what: "the datastores' versions",
          read: (
            signal: AbortSignal,
          ): Promise<InstallationHealthDatastoreVersions> => {
            return readers.datastoreVersions!(
              {
                postgres: isPostgresConnected,
                clickhouse: isClickhouseConnected,
                valkey: isValkeyConnected,
              },
              signal,
            );
          },
          fallback: null,
        })
      : Promise.resolve(null);

  /*
   * What lies between this version and the latest (#12885), for the
   * version's finding, within the read deadline (#12760).
   */
  const updateRead: Promise<InstallationHealthUpdate | null> =
    readers.update && isPostgresConnected
      ? reads.fact<InstallationHealthUpdate | null>({
          what: "the releases since this version",
          read: readers.update,
          fallback: null,
        })
      : Promise.resolve(null);

  const [
    migrations,
    clickhouseDisksRead,
    queues,
    latestVersion,
    serverSetup,
    serverProducts,
    areScheduledBackupsOn,
    globalProbesBehind,
    probeWorkRefusals,
    valkeyHealth,
    queueValkeyHealth,
    postgresHealth,
    clickhouseHealth,
    probeFleetDiagnostics,
    sharedVisitorAddresses,
    runtimeConfig,
    tlsCertificateIssues,
    servedCertificate,
    uploadedCertificatesExpiring,
    enterpriseLicense,
    extendedSendingChannels,
    ownChecks,
    selfHeartbeat,
    scheduledJobs,
    customChannels,
    queueWaits,
    processes,
    globalProbeReleases,
  ] = await Promise.all([
    reads.ask<JSONObject | null>({
      check: InstallationHealthCheck.Migrations,
      what: "migrations",
      read: readers.migrations,
      fallback: null,
      needs: [postgres],
    }),
    reads.ask<
      | InstallationHealthFacts["clickhouseDisks"]
      | InstallationHealthClickhouseDisks
    >({
      check: InstallationHealthCheck.ClickhouseDisk,
      what: "ClickHouse's disks",
      read: readers.clickhouseDisks,
      fallback: [],
      needs: [clickhouse],
    }),
    reads.ask<JSONArray>({
      check: InstallationHealthCheck.Queues,
      what: "the queues",
      read: readers.queues,
      fallback: [],
      needs: [queueValkey],
    }),
    reads.ask<string | null>({
      check: InstallationHealthCheck.Version,
      what: "the version",
      read: readers.latestVersion,
      fallback: null,
      needs: [postgres],
    }),
    reads.ask<ServerSetupChecklistAnswer | null>({
      check: InstallationHealthCheck.ServerSetup,
      what: "the server setup checklist",
      read: readers.serverSetup,
      fallback: null,
      needs: [postgres],
    }),
    // What an admin saved is in PostgreSQL. Facts for a terminal, not a check.
    isPostgresConnected
      ? // Within the read deadline, as every other read (#12760).
        reads.fact<ServerProductsAnswer | null>({
          what: "the products switched off on this server",
          read: readers.serverProducts,
          fallback: null,
        })
      : Promise.resolve(null),
    // And the Enterprise Edition's backup settings (#12897), a fact as well.
    isPostgresConnected
      ? reads.fact<boolean | null>({
          what: "whether scheduled backups are on",
          read: readers.areScheduledBackupsOn,
          fallback: null,
        })
      : Promise.resolve(null),
    reads.ask<Array<InstallationHealthProbeBehind> | null>({
      check: InstallationHealthCheck.GlobalProbes,
      what: "whether the global probes are behind",
      read: readers.globalProbesBehind,
      fallback: null,
      needs: [postgres],
    }),
    // Every replica writes its view in Valkey.
    reads.ask<ProbeWorkRefusals | null>({
      check: InstallationHealthCheck.GlobalProbes,
      what: "whether the App replicas hand the probes their work",
      read: readers.probeWorkRefusals,
      fallback: null,
      needs: [valkey],
    }),
    reads.ask<InstallationHealthValkeySnapshot | null>({
      check: InstallationHealthCheck.ValkeyHealth,
      what: "Valkey health",
      read: readers.valkeyHealth,
      fallback: null,
      needs: [valkey],
    }),
    isQueueValkeySeparate
      ? reads.ask<InstallationHealthValkeySnapshot | null>({
          check: InstallationHealthCheck.ValkeyHealth,
          what: "Queue Valkey health",
          read: readers.queueValkeyHealth,
          fallback: null,
          needs: [queueValkey],
        })
      : Promise.resolve(null),
    reads.ask<InstallationHealthPostgresSnapshot | null>({
      check: InstallationHealthCheck.PostgresHealth,
      what: "PostgreSQL health",
      // Through the doctor's own connection while OneUptime's pool is full (#12767).
      read: datastoreErrors.postgresHealthRead(readers.postgresHealth),
      fallback: null,
      needs: [datastoreErrors.postgresForHealth(postgres)],
    }),
    // Each half while its datastore answers: what was not asked is said after.
    reads.ask<InstallationHealthClickhouseSnapshot | null>({
      check: InstallationHealthCheck.ClickhouseHealth,
      what: "ClickHouse health",
      read: readers.clickhouseHealth
        ? (
            signal: AbortSignal,
          ): Promise<InstallationHealthClickhouseSnapshot | null> => {
            return readers.clickhouseHealth!(
              {
                isClickhouseConnected: isClickhouseConnected,
                isValkeyConnected: isValkeyConnected,
              },
              signal,
            );
          }
        : undefined,
      fallback: null,
      needs: isValkeyConnected ? [] : [clickhouse],
    }),
    reads.ask<ProbeFleetDiagnosticsSummary | null>({
      check: InstallationHealthCheck.ProbeFleet,
      what: "probe fleet diagnostics",
      read: readers.probeFleetDiagnostics,
      fallback: null,
      needs: [postgres, valkey],
    }),
    reads.ask<Array<InstallationHealthSharedVisitorAddress> | null>({
      check: InstallationHealthCheck.SharedVisitorAddresses,
      what: "shared visitor addresses",
      read: readers.sharedVisitorAddresses,
      fallback: null,
      needs: [postgres],
    }),
    reads.ask<InstallationHealthRuntimeConfig | null>({
      check: InstallationHealthCheck.RuntimeConfig,
      what: "runtime configuration",
      read: readers.runtimeConfig,
      fallback: null,
    }),
    reads.ask<Array<InstallationHealthTlsCertificateIssue> | null>({
      check: InstallationHealthCheck.TlsCertificates,
      what: "TLS certificates",
      read: readers.tlsCertificateIssues,
      fallback: null,
      needs: [postgres],
    }),
    /*
     * The certificate people get at HOST (#12969), which asks no datastore,
     * and the uploaded ones near their end (#12972): parts of the TLS check.
     */
    reads.ask<ServedCertificateFact | null>({
      check: InstallationHealthCheck.TlsCertificates,
      what: "the certificate people get at HOST",
      read: readers.servedCertificate,
      fallback: null,
    }),
    reads.ask<Array<InstallationHealthUploadedCertificates> | null>({
      check: InstallationHealthCheck.TlsCertificates,
      what: "uploaded certificates",
      read: readers.uploadedCertificatesExpiring,
      fallback: null,
      needs: [postgres],
    }),
    reads.ask<InstallationHealthEnterpriseLicense | null>({
      check: InstallationHealthCheck.EnterpriseLicense,
      what: "the enterprise license",
      read: readers.enterpriseLicense,
      fallback: null,
      needs: [postgres],
    }),
    reads.ask<Array<InstallationHealthExtendedSendingChannel> | null>({
      check: InstallationHealthCheck.ExtendedSendingChannels,
      what: "extended sending channels",
      read: readers.extendedSendingChannels,
      fallback: null,
      needs: [postgres],
    }),
    // OneUptime's own checks' last runs, which are in Valkey (#12927).
    reads.ask<InstallationHealthOwnChecks | null>({
      check: InstallationHealthCheck.OwnChecks,
      what: "when OneUptime's own checks last ran",
      read: readers.ownChecks,
      fallback: null,
      needs: [valkey],
    }),
    // The heartbeat last sent, which is in Valkey too (#12784).
    reads.ask<InstallationHealthSelfHeartbeat | null>({
      check: InstallationHealthCheck.SelfHeartbeat,
      what: "the heartbeat last sent",
      read: readers.selfHeartbeat,
      fallback: null,
      needs: [valkey],
    }),
    // How each scheduled job's runs went, which is in Valkey too (#12929).
    reads.ask<InstallationHealthScheduledJobs | null>({
      check: InstallationHealthCheck.ScheduledJobs,
      what: "how the scheduled jobs last ran",
      read: readers.scheduledJobs,
      fallback: null,
      needs: [valkey],
    }),
    // The custom notification channels that are on, and how their pages go (#12943).
    reads.ask<Array<CustomChannelHealthFact> | null>({
      check: InstallationHealthCheck.CustomChannels,
      what: "custom channels",
      read: readers.customChannels,
      fallback: null,
      needs: [postgres],
    }),
    // Where the queues are read, how long each one's oldest job has waited (#12931).
    canReadQueues
      ? reads.fact<Array<QueueWaitReading> | null>({
          what: "how long the queues' oldest jobs have waited",
          read: readers.queueWaits,
          fallback: null,
        })
      : Promise.resolve(null),
    /*
     * Every server process, and how its boots ended, which is in Valkey too
     * (#12763). The reader gives nothing for a read that failed: said as
     * a check that could not run, never as no process in trouble (#12759).
     */
    reads.ask<ProcessFleet | null>({
      check: InstallationHealthCheck.Processes,
      what: "the server's processes",
      read: readers.processes
        ? async (): Promise<ProcessFleet | null> => {
            const fleet: ProcessFleet | null = await readers.processes!();

            if (!fleet) {
              throw new Error("their records in Valkey could not be read");
            }

            return fleet;
          }
        : undefined,
      fallback: null,
      needs: [valkey],
    }),
    // The connected global probes' releases, which are in PostgreSQL (#12772).
    reads.ask<InstallationHealthGlobalProbeReleases | null>({
      check: InstallationHealthCheck.GlobalProbes,
      what: "the global probes' releases",
      read: readers.globalProbeReleases,
      fallback: null,
      needs: [postgres],
    }),
  ]);

  /*
   * What the readers read only in part, as they said it (#12759): a query
   * of a datastore's health that failed, ClickHouse's health while one of
   * its datastores does not answer, ClickHouse replicas that did not
   * answer, queues whose counts could not be read, a migration runner whose
   * status could not be read, and the setup checklist's facts.
   */
  if (postgresHealth?.unread && postgresHealth.unread.length > 0) {
    reads.couldNotRead(
      InstallationHealthCheck.PostgresHealth,
      postgresHealth.unread.join("; "),
    );
  }

  if (readers.clickhouseHealth) {
    if (!isClickhouseConnected) {
      reads.notAsked(InstallationHealthCheck.ClickhouseHealth, clickhouse);
    }

    if (!isValkeyConnected) {
      reads.notAsked(InstallationHealthCheck.ClickhouseHealth, valkey);
    }
  }

  if (clickhouseHealth?.unread && clickhouseHealth.unread.length > 0) {
    reads.couldNotRead(
      InstallationHealthCheck.ClickhouseHealth,
      clickhouseHealth.unread.join("; "),
    );
  }

  const clickhouseDisks: InstallationHealthFacts["clickhouseDisks"] =
    Array.isArray(clickhouseDisksRead)
      ? clickhouseDisksRead
      : clickhouseDisksRead.disks;

  if (
    !Array.isArray(clickhouseDisksRead) &&
    clickhouseDisksRead.unansweredReplicas.length > 0
  ) {
    reads.replicasDidNotAnswer(
      InstallationHealthCheck.ClickhouseDisk,
      clickhouseDisksRead.unansweredReplicas,
    );
  }

  const unreadQueues: Array<JSONObject> = queues
    .map((queue: unknown): JSONObject => {
      return (queue || {}) as JSONObject;
    })
    .filter((row: JSONObject): boolean => {
      return row["error"] === true;
    });

  if (unreadQueues.length > 0) {
    reads.couldNotRead(
      InstallationHealthCheck.Queues,
      `${String(unreadQueues[0]!["errorMessage"] || "their counts could not be read")} (${unreadQueues
        .map((row: JSONObject): string => {
          return String(row["name"] || "");
        })
        .join(", ")})`,
    );
  }

  // Who works the queues here, for the fixes (#12927).
  let queueWorkers: InstallationHealthQueueWorkers | null = null;

  if (readers.queueWorkers) {
    try {
      queueWorkers = readers.queueWorkers();
    } catch (err) {
      logger.error(
        "AdminHealth: could not read who works the queues for the doctor",
      );
      logger.error(err);
    }
  }

  /*
   * Whether the queues' findings can link to the Background Queues page
   * (#12932). When it cannot be read, they link to pages every edition has.
   */
  let isEnterpriseEdition: boolean | undefined = undefined;

  if (readers.isEnterpriseEdition) {
    try {
      isEnterpriseEdition = readers.isEnterpriseEdition();
    } catch (err) {
      isEnterpriseEdition = false;
      logger.error("AdminHealth: could not read the edition for the doctor");
      logger.error(err);
    }
  }

  const postgresMigrations: JSONObject | undefined = migrations?.[
    "postgres"
  ] as JSONObject | undefined;
  const dataMigrations: JSONObject | undefined = migrations?.[
    "dataMigrations"
  ] as JSONObject | undefined;
  const pendingOf: (status: JSONObject | undefined) => number = (
    status: JSONObject | undefined,
  ): number => {
    return status && status["connected"] === true
      ? toNumberOrNull(status["totalPending"]) || 0
      : 0;
  };
  // An upgrade to a newer release that stopped, read with the migrations (#12883).
  const upgrade: InstallationHealthUpgrade | null = UpgradeHealthUtil.read(
    migrations?.["upgrade"],
  );
  /*
   * What the ClickHouse schema sync could not do, with whether data
   * migrations are left that may change it, and the startup migrations that
   * failed (#12891), read with the migrations.
   */
  const clickhouseSchema: InstallationHealthClickhouseSchema | null =
    MigrationStepsHealthUtil.readClickhouseSchema(
      migrations?.["clickhouseSchema"],
      pendingOf(dataMigrations),
    );
  const startupMigrationFailures: Array<InstallationHealthStartupMigrationFailure> =
    MigrationStepsHealthUtil.readStartupMigrationFailures(
      (migrations?.["startupMigrations"] as JSONObject | undefined)?.[
        "recentFailures"
      ],
    );
  // Migrations a newer OneUptime applied (#12775): said only where there are some.
  const migrationsAhead: MigrationsAhead | null = getMigrationsAhead({
    postgres: postgresMigrations,
    dataMigrations: dataMigrations,
  });

  for (const [status, runner] of [
    [postgresMigrations, "schema migrations"],
    [dataMigrations, "data migrations"],
  ] as Array<[JSONObject | undefined, string]>) {
    if (status && typeof status["error"] === "string") {
      reads.couldNotRead(
        InstallationHealthCheck.Migrations,
        `${status["error"]} (${runner})`,
      );
    }
  }

  if (serverSetup?.unreadable && serverSetup.unreadable.length > 0) {
    reads.couldNotRead(
      InstallationHealthCheck.ServerSetup,
      `${serverSetup.unreadable.join(", ")} could not be read`,
    );
  }

  return {
    isPostgresConnected: isPostgresConnected,
    isClickhouseConnected: isClickhouseConnected,
    isValkeyConnected: isValkeyConnected,
    isQueueValkeySeparate: isQueueValkeySeparate,
    isQueueValkeyConnected: isQueueValkeyConnected,
    valkeyHealth: valkeyHealth,
    queueValkeyHealth: queueValkeyHealth,
    postgresHealth: postgresHealth,
    clickhouseHealth: clickhouseHealth,
    datastoreVersions: await datastoreVersionsRead,
    migrations: migrations
      ? {
          pending: pendingOf(postgresMigrations) + pendingOf(dataMigrations),
          failure:
            getPendingMigrationFailure(postgresMigrations) ||
            getPendingMigrationFailure(dataMigrations),
          ...(migrationsAhead ? { ahead: migrationsAhead } : {}),
        }
      : null,
    // Only while there is one: facts without it are as before.
    ...(upgrade ? { upgrade: upgrade } : {}),
    ...(clickhouseSchema ? { clickhouseSchema: clickhouseSchema } : {}),
    ...(startupMigrationFailures.length > 0
      ? { startupMigrationFailures: startupMigrationFailures }
      : {}),
    clickhouseDisks: clickhouseDisks,
    queues: queues
      .map((queue: unknown): InstallationHealthQueue => {
        const row: JSONObject = (queue || {}) as JSONObject;

        return {
          name: String(row["name"] || ""),
          waiting: toNumberOrNull(row["waiting"]) || 0,
          // Null when Valkey would not say (#12927): never read as none.
          workers: toNumberOrNull(row["workers"]),
          overdue: toNumberOrNull(row["overdue"]),
          // Its jobs that failed lately (#12932): null when unread, left out when not asked.
          ...(row["recentFailures"] !== undefined
            ? {
                failures: QueueJobFailuresHealthUtil.toQueueFailures(
                  row["recentFailures"],
                ),
              }
            : {}),
          // The failed jobs it keeps (#12933): the audit log's are entries ClickHouse never stored.
          ...(row["failed"] !== undefined
            ? { failed: toNumberOrNull(row["failed"]) }
            : {}),
        };
      })
      .filter((queue: { name: string }): boolean => {
        return Boolean(queue.name);
      }),
    receivingHistory: await receivingHistoryRead,
    telemetryIngestRefusals: await telemetryIngestRefusalsRead,
    postgresDiskFullWrite: await postgresDiskFullWriteRead,
    clockReadings: await clockReadingsRead,
    queueWorkers: queueWorkers,
    ...(isEnterpriseEdition !== undefined
      ? { isEnterpriseEdition: isEnterpriseEdition }
      : {}),
    ownChecks: ownChecks,
    scheduledJobs: scheduledJobs,
    // Only on a server that sends one: facts without it are as before.
    ...(selfHeartbeat ? { selfHeartbeat: selfHeartbeat } : {}),
    // Only when read: facts without them say nothing of the processes.
    ...(processes ? { processes: processes } : {}),
    // Only when read: facts without them say nothing of the probes' releases.
    ...(globalProbeReleases
      ? { globalProbeReleases: globalProbeReleases }
      : {}),
    // What the QueueBacklog finding judges each queue by (#12931).
    queueWaits: queueWaits,
    globalProbesBehind: globalProbesBehind,
    globalProbesDisconnected: await globalProbesDisconnectedRead,
    globalRunners: await globalRunnersRead,
    probeWorkRefusals: probeWorkRefusals,
    realtimeConnectionErrors: await realtimeConnectionErrorsRead,
    realtimeTransports: await realtimeTransportsRead,
    addressCheck: await addressCheckRead,
    networkCheck: await networkCheckRead,
    probeFleetDiagnostics: probeFleetDiagnostics,
    sharedVisitorAddresses: sharedVisitorAddresses,
    runtimeConfig: runtimeConfig,
    tlsCertificateIssues: tlsCertificateIssues,
    servedCertificate: servedCertificate,
    uploadedCertificatesExpiring: uploadedCertificatesExpiring,
    enterpriseLicense: enterpriseLicense,
    extendedSendingChannels: extendedSendingChannels,
    twilioCallbacks: await twilioCallbacksRead,
    hostChecks: await hostChecksRead,
    customChannels: customChannels,
    notificationDelivery: await notificationDeliveryRead,
    version: {
      current: AppVersion,
      latest: latestVersion,
      isUpdateAvailable: VersionUtil.isUpdateAvailable({
        currentVersion: AppVersion,
        latestVersion: latestVersion,
      }),
      isUpdateCheckDisabled: DisableUpdateCheck,
    },
    // Only from a reader that asks: facts without it are as before.
    ...(readers.update ? { update: await updateRead } : {}),
    serverSetup: serverSetup,
    serverProducts: serverProducts,
    areScheduledBackupsOn: areScheduledBackupsOn,
    // Its fixes name this install's steps only (#12793).
    installKind: getServerInstallKind(process.env),
    // A failed migration runs again in the chart's migrate Job (#12889).
    migrateJob: getMigrateJob(process.env),
    // The workers' setting is the app's or theirs, by who runs the jobs (#12931).
    queueJobsRunBy: readQueueJobsRunBy(process.env),
    // Past it, a Telemetry batch waiting in the queue is lost (#12768).
    telemetryBodyLifetimeSeconds: readTelemetryBodyLifetimeSeconds(process.env),
    // Behind PgBouncer, the connections finding is its pools' (#12913).
    isBehindPgBouncer: isPostgresBehindPgBouncer(process.env),
    /*
     * The checks that could not run, and why (#12759): last, once every
     * read above has answered, the live updates connections' too.
     */
    unchecked: reads.getUnchecked(),
    // The datastores that took too long to answer their ping (#12760).
    ...(reads.getSlowPings().length > 0
      ? { slowPings: reads.getSlowPings() }
      : {}),
    // Why each that did not answer did not, and OneUptime's pool (#12767).
    ...datastoreErrors.getFacts(),
  };
}

type InstallationHealthHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void>;

/*
 * Where the Admin Dashboard that asks was opened (its `openedAt`, the
 * browser's window.location.origin), when HOST and HTTP_PROTOCOL make the
 * links OneUptime builds point elsewhere (#12777, OpenedAddress), with the
 * fix for how this server was installed. Null when they agree, and when no
 * address, or no address that reads as one, was sent.
 */
export const getOpenedAddressMismatch: (
  openedAt: unknown,
) => InstallationHealthAddressMismatch | null = (
  openedAt: unknown,
): InstallationHealthAddressMismatch | null => {
  return OpenedAddressUtil.getMismatch({
    openedAt: openedAt,
    host: Host,
    httpProtocol: HttpProtocol === Protocol.HTTPS ? "https" : "http",
    installKind: getServerInstallKind(process.env),
  });
};

/*
 * Both routes answer the same findings. Only the doctor's answer carries the
 * address proof: the doctor asks HOST for it from outside the containers, to
 * tell this OneUptime from another server at that address. Only the Admin
 * Dashboard's GET says where it was opened: the doctor's POST, made from
 * the server, never compares an address.
 */
const answerInstallationHealth: (options: {
  withAddressProof: boolean;
  withOpenedAddress: boolean;
}) => InstallationHealthHandler = (options: {
  withAddressProof: boolean;
  withOpenedAddress: boolean;
}): InstallationHealthHandler => {
  return async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const checkLive: () => Promise<InstallationHealthAnswer> =
        async (): Promise<InstallationHealthAnswer> => {
          return InstallationHealthUtil.getAnswer({
            facts: await getInstallationHealthFacts(),
            addressProof: options.withAddressProof
              ? CustomDomainServerReadiness.createProof()
              : null,
            checkedAt: OneUptimeDate.getCurrentDate().toISOString(),
          });
        };

      /*
       * The Admin Dashboard's GET is served the answer the Workers kept
       * while it is younger than 5 minutes, and ?live=true checks again
       * (#12786). The POST of npm run doctor and diagnose.sh always checks
       * live.
       */
      const kept: InstallationHealthAnswer = options.withAddressProof
        ? await checkLive()
        : await getInstallationHealthAnswerForReader({
            isLiveAsked: req.query["live"] === "true",
            checkLive: checkLive,
          });

      /*
       * Where the Admin Dashboard was opened (#12777) is this request's
       * alone: its finding joins the answer served, never the answer kept
       * for the next reader, who may have opened it elsewhere.
       */
      const answer: InstallationHealthAnswer = options.withOpenedAddress
        ? InstallationHealthUtil.withAddressMismatch({
            answer: kept,
            mismatch: getOpenedAddressMismatch(req.query["openedAt"]),
          })
        : /*
           * The doctors that ask with the POST check the host and the
           * cluster themselves: what the scheduled doctor reported of them
           * is left out, or they would say it twice (#12820).
           */
          HostChecksUtil.withoutReportedChecks(kept);

      /*
       * The fixes this server runs itself, on the findings the Admin
       * Dashboard shows (#12802): read now, by the server that runs them.
       */
      const served: InstallationHealthAnswer = options.withOpenedAddress
        ? await withInstallationHealthActions(answer)
        : answer;

      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(served)) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  };
};

// The Admin Dashboard's "What needs attention" card.
router.get(
  "/doctor",
  MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
  answerInstallationHealth({
    withAddressProof: false,
    withOpenedAddress: true,
  }),
);

// `npm run doctor` and HelmChart/Public/diagnose.sh, with the cluster key.
router.post(
  "/doctor",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  answerInstallationHealth({
    withAddressProof: true,
    withOpenedAddress: false,
  }),
);

/*
 * The Health page's Network check (#12778, AdminHealthNetwork): what the
 * last one found, kept for a day, and a new one when the admin asks for
 * it - only the POST runs one, never loading the page. A master admin's
 * session only. Both answer Network & domains too (#12982), whose Run
 * again runs the address check beside it.
 */
router.get(
  "/network",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  answerNetworkCheck({ runsCheck: false, pageReaders: NETWORK_PAGE_READERS }),
);

router.post(
  "/network",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  answerNetworkCheck({ runsCheck: true, pageReaders: NETWORK_PAGE_READERS }),
);

/*
 * The address check (#12976, AdminHealthAddress): HTTP_PROTOCOL://HOST
 * asked as a visitor asks it, through the proxy in front - WebSocket, a
 * 50 MB body, gRPC - run now, and its findings in the words Admin Health
 * says them, for `npm run doctor` and diagnose.sh, with the cluster key.
 */
router.post(
  "/address-check",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  answerAddressCheck(),
);

/*
 * What needed attention, and when (#12786): the record the Workers keep
 * every 5 minutes (InstanceHealth:RecordFindings) - each finding's periods,
 * each day's score, the stretches no check ran, and whether the Workers
 * still record. ?days= (1 to 90, 30 by default) and ?timezone= (an IANA
 * zone, UTC otherwise), which the days are counted in. Every edition.
 * With what changed on the server in that time (#12800): process starts,
 * version changes, settings saved and migrations run.
 */
router.get(
  "/findings-history",
  MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const history: InstallationHealthHistoryAnswer =
        await readInstallationHealthHistory({
          days: req.query["days"],
          timezone: req.query["timezone"],
        });

      return Response.sendJsonObjectResponse(
        req,
        res,
        JSON.parse(JSON.stringify(history)) as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * ---------------------------------------------------------------------------
 * `npm run backup` says it ran (#7026)
 *
 * backup.sh, on the Docker Compose server, tells the server how each run
 * went - { succeeded, sizeInBytes, clickhouse } - through Scripts/Install/
 * BackupScriptRun.js, which presents the cluster key from that server's
 * config.env to its own ingress, as `npm run doctor` does: the setup
 * checklist's Backups item is then measured, not the admin's word.
 *
 * The cluster key only: only the server's operator holds it, so neither a
 * project's member, an outsider nor a session of any kind can mark a server
 * as backed up (the router hands the route ClusterKeyAuthorization's check,
 * which refuses a missing, wrong or shipped key, and the key in a URL). The
 * server keeps when it was told, whether it succeeded, the dump's size and
 * how its ClickHouse part went (`clickhouse`, #12910), why it was refused
 * (`refused`, #12897) and how its copy off the server went (`offsite`,
 * #12899) (GlobalConfig.backupScriptLastRun), and nothing else the body
 * holds.
 *
 * An older server answers the newer script with a 404, which the script
 * says and lets the backup be; an older script never calls it, and the
 * checklist reads as before.
 *
 * A Kubernetes install's own backups check in here too (#12904), through
 * the app image's scripts/backup-check-in.js: the chart's CronJob runs it
 * for CloudNativePG's, any other tool in the app's pod. It says
 * `source: "kubernetes"` and when the backup finished (`finishedAt`), which
 * the server keeps instead of its own time.
 * ---------------------------------------------------------------------------
 */
router.post(
  "/backup-run",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const checkIn: BackupScriptCheckIn | null = readBackupScriptCheckIn(
        req.body,
      );

      if (!checkIn) {
        throw new BadDataException(
          "Say how the backup went: succeeded, true or false, and the size of the dump in bytes. When said, finishedAt is an ISO date, such as 2026-12-04T03:00:00Z, and source is kubernetes.",
        );
      }

      const run: BackupScriptRun = await BackupScriptRuns.record({
        checkIn: checkIn,
      });

      return Response.sendJsonObjectResponse(req, res, {
        recorded: true,
        at: run.at,
        succeeded: run.succeeded,
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * The scheduled doctor's reports (#12820, AdminHealthHostChecks): what
 * `npm run doctor -- --report` saw on the Docker Compose server, and the
 * Helm chart's doctor CronJob in the cluster, or that a schedule was
 * turned off. The cluster key only, as /backup-run takes it.
 */
router.post(
  "/host-checks",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        await answerHostChecks(req.body),
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Every running OneUptime process (#12796): each process of the App image,
 * the global probes and the global Runner, with its role, its host and the
 * release it runs, whether they all run one, and Valkey's release
 * (AdminHealthProcesses). OneUptime Health > Support Bundle lists them; the
 * bundle's `runningProcesses` is the same answer. A path of its own: GET
 * /processes answers the server's processes and their boots (#12763). A
 * master admin's session only, as the page's other reads.
 */
router.get(
  "/running-processes",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return Response.sendJsonObjectResponse(
        req,
        res,
        await getFleetProcesses(),
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Support bundle: a single JSON document with the instance version & runtime,
 * redacted (non-secret) configuration, component health, migration status,
 * Postgres + ClickHouse runtime diagnostics, full schema, deep failed-job
 * detail and diagnostic logs. Credentials are scrubbed everywhere (config,
 * DDL, connection strings, sensitive field names), but — because operators
 * asked for it to debug — this bundle now DOES include failed-job bodies and
 * application / datastore logs, which can contain customer data. So it is no
 * longer guaranteed free of customer data: it should be reviewed before being
 * shared externally. Like the migration status above, it is available on every
 * edition for master admins.
 *
 * It also lists every running OneUptime process and Valkey's release
 * (`runningProcesses`), the Admin Dashboard's settings as switches, kinds and
 * numbers only (`settings`, SupportBundleSettings) and the last 30 days of
 * health history (`history`, SupportBundleHistory) (#12796), and goes out
 * gzipped, never cached (SupportBundleResponse). OneUptime Health > Support
 * Bundle lists each of its sections (SupportBundleContents).
 *
 * The command-line bundles - `npm run doctor -- --bundle` and
 * `./diagnose.sh --bundle` - put it in their archive beside what only the
 * host sees, asked with the cluster key, as the doctor's POST (#12797).
 */
function answerSupportBundle(): InstallationHealthHandler {
  return async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const generatedAt: string = OneUptimeDate.getCurrentDate().toISOString();
      // What the last Network check found (#12778): the bundle runs none.
      const networkCheckRead: Promise<NetworkCheckResult | null> =
        readOr<NetworkCheckResult | null>(
          (): Promise<NetworkCheckResult | null> => {
            return NetworkCheckStore.read();
          },
          null,
          "the last Network check for support bundle",
        );
      /*
       * Network & domains, as the page shows it and Copy for support copies
       * it (#12982), from what the last checks found: the bundle runs none.
       */
      const networkPageRead: Promise<NetworkPageAnswer | null> =
        readOr<NetworkPageAnswer | null>(
          async (): Promise<NetworkPageAnswer> => {
            return await readNetworkPage({
              readers: NETWORK_PAGE_READERS,
              network: await networkCheckRead,
            });
          },
          null,
          "Network & domains for support bundle",
        );
      // How every project's notifications went, the last 24 hours by the hour (#12948).
      const notificationDeliveryRead: Promise<NotificationDeliveryBundle | null> =
        readOr<NotificationDeliveryBundle | null>(
          (): Promise<NotificationDeliveryBundle> => {
            return getDeliveryBundle();
          },
          null,
          "notification delivery for support bundle",
        );
      /*
       * Every running OneUptime process and Valkey's release, the Admin
       * Dashboard's settings and the last 30 days of health history
       * (#12796): each read on its own, so one that fails is null.
       */
      const processesRead: Promise<JSONObject | null> =
        readOr<JSONObject | null>(
          getFleetProcesses,
          null,
          "the running processes for support bundle",
        );
      const adminDashboardSettingsRead: Promise<JSONObject | null> =
        PostgresAppInstance.getDataSource()
          ? readOr<JSONObject | null>(
              getAdminDashboardSettings,
              null,
              "the Admin Dashboard's settings for support bundle",
            )
          : Promise.resolve(null);
      const historyRead: Promise<JSONObject | null> = readOr<JSONObject | null>(
        (): Promise<JSONObject> => {
          return getSupportBundleHistory();
        },
        null,
        "the health history for support bundle",
      );
      // Twilio's callbacks refused in the last day, by kind, and those never arriving (#12940).
      const twilioCallbacksRead: Promise<InstallationHealthTwilioCallbacks | null> =
        readOr<InstallationHealthTwilioCallbacks | null>(
          readScrubbedTwilioCallbacks,
          null,
          "Twilio's callbacks for support bundle",
        );
      const [
        migrations,
        postgresSchema,
        clickhouseSchema,
        postgresStats,
        clickhouseStats,
        redisStats,
        queueRedisStats,
        queueStats,
        queueDiagnostics,
        postgresDiagnostics,
        postgresClusterHealth,
        clickhouseDiagnostics,
        clickhouseTelemetryIngestion,
        receivingHistory,
        logs,
        supportBundleLicense,
        doctorAnswer,
        // Each limit, its last 30 days and when it runs out (#12799).
        capacityAnswer,
        visitorAddresses,
        globalProbesBehind,
        probeWorkRefusals,
        probeFleetDiagnostics,
        postgresReadReplica,
        tlsCertificates,
        processes,
        versions,
      ] = await Promise.all([
        getMigrationStatus(),
        getPostgresSchema(),
        getClickhouseSchema(),
        getPostgresStats(),
        getClickhouseStats(),
        getRedisStats(),
        getQueueRedisStats(),
        getQueueStats(),
        getQueueDiagnostics(),
        getPostgresDiagnostics(),
        getPostgresClusterHealth(),
        getClickhouseDiagnostics(),
        getClickhouseTelemetryIngestion(),
        readOr<JSONObject | null>(
          async (): Promise<JSONObject> => {
            const history: ReceivingHistory | null = await readReceivingHistory(
              {
                days: RECEIVING_HISTORY_BUNDLE_DAYS,
              },
            );

            return history
              ? ReceivingHistoryUtil.toJSON(history)
              : ReceivingHistoryUtil.uncheckedJSON(
                  RECEIVING_HISTORY_BUNDLE_DAYS,
                );
          },
          null,
          "when OneUptime was not receiving and lost telemetry for support bundle",
        ),
        // Every process's warnings and errors of the last day, each role's (#12827).
        getDiagnosticLogs(DEFAULT_FLEET_LOG_QUERY, {
          limitPerRole: SUPPORT_BUNDLE_LOG_LINES_PER_ROLE,
        }),
        getSupportBundleLicense(),
        readOr<InstallationHealthAnswer | null>(
          async (): Promise<InstallationHealthAnswer> => {
            return InstallationHealthUtil.getAnswer({
              facts: await getInstallationHealthFacts(),
              addressProof: null,
              checkedAt: generatedAt,
            });
          },
          null,
          "doctor diagnostics for support bundle",
        ),
        readOr<InstanceCapacityAnswer | null>(
          getInstanceCapacityAnswer,
          null,
          "capacity for support bundle",
        ),
        readOr<JSONObject | null>(
          async (): Promise<JSONObject> => {
            const report: SharedVisitorAddressesReport =
              await getSharedVisitorAddresses();

            return {
              checked: report.checked,
              windowDays: report.windowDays,
              minimumPeople: report.minimumPeople,
              trustedProxyHops: report.trustedProxyHops,
              addressCount: report.addressCount,
              addresses: report.addresses.map(
                (shared: SharedVisitorAddress): JSONObject => {
                  return {
                    address: shared.address,
                    people: shared.people,
                    lastSeenAt: shared.lastSeenAt,
                  };
                },
              ),
            };
          },
          null,
          "visitor addresses for support bundle",
        ),
        PostgresAppInstance.getDataSource()
          ? readOr<Array<InstallationHealthProbeBehind>>(
              readGlobalProbesBehind,
              [],
              "global probes behind for support bundle",
            )
          : Promise.resolve([]),
        Redis.isConnected()
          ? readOr<ProbeWorkRefusals | null>(
              (): Promise<ProbeWorkRefusals | null> => {
                return ProbeSchedulingFleetMetrics.readWorkRefusals();
              },
              null,
              "probe work refusals for support bundle",
            )
          : Promise.resolve(null),
        readOr<ProbeFleetDiagnosticsSummary | null>(
          readProbeFleetDiagnostics,
          null,
          "probe fleet diagnostics for support bundle",
        ),
        readOr<JSONObject | null>(
          getRedactedPostgresReadReplicaDiagnostics,
          null,
          "Postgres read replica diagnostics for support bundle",
        ),
        readOr<JSONObject | null>(
          async (): Promise<JSONObject | null> => {
            return serializeTlsCertificateSummary(
              await readTlsCertificateExpirySummary(),
            );
          },
          null,
          "TLS certificate summary for support bundle",
        ),
        // Every server process, and the boots that ended in the last day (#12763).
        Redis.isConnected()
          ? readOr<ProcessFleet | null>(
              (): Promise<ProcessFleet | null> => {
                return ProcessRegistry.read();
              },
              null,
              "the server's processes for support bundle",
            )
          : Promise.resolve(null),
        // Every part of OneUptime and the release it runs (#12772).
        readOr<InstallationVersions | null>(
          readInstallationVersions,
          null,
          "the versions for support bundle",
        ),
      ]);

      /*
       * What needed attention over the last 30 days, and when (#12786): the
       * record the Workers keep, its days counted in UTC. With what changed
       * on the server (#12800), whoever saved settings named by their id
       * alone: the bundle leaves the server.
       */
      const doctorHistory: InstallationHealthHistoryAnswer | null =
        await readOr<InstallationHealthHistoryAnswer | null>(
          (): Promise<InstallationHealthHistoryAnswer> => {
            return readInstallationHealthHistory({
              days: INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS,
              timezone: "UTC",
              withActorNames: false,
            });
          },
          null,
          "the history of what needed attention for support bundle",
        );

      const bundle: JSONObject = {
        generatedAt: generatedAt,
        instance: {
          appVersion: AppVersion,
          gitSha: GitSha,
          // The edition this process actually runs, not the raw env flag.
          edition: getSupportBundleEdition(),
          license: supportBundleLicense,
          host: Host,
          nodeVersion: process.version,
        },
        // Beside `processes` below, the server's processes and their boots (#12763).
        runningProcesses: await processesRead,
        runtime: getRuntimeInfo(),
        config: getRedactedConfig(),
        configWarnings: getRedactedConfigWarnings(),
        // Every setting of the list, each with where its value comes from; a secret only as set, placeholder or unset (#12879).
        settings: getSupportBundleSettings() as JSONArray,
        adminDashboardSettings: await adminDashboardSettingsRead,
        doctor: doctorAnswer
          ? (JSON.parse(JSON.stringify(doctorAnswer)) as JSONObject)
          : null,
        capacity: capacityAnswer
          ? (JSON.parse(JSON.stringify(capacityAnswer)) as JSONObject)
          : null,
        doctorHistory: doctorHistory
          ? (JSON.parse(JSON.stringify(doctorHistory)) as JSONObject)
          : null,
        network: JSON.parse(
          JSON.stringify(await networkCheckRead),
        ) as JSONObject | null,
        // Network & domains, as the page shows it (#12982).
        networkAndDomains: JSON.parse(
          JSON.stringify(await networkPageRead),
        ) as JSONObject | null,
        /*
         * Counts by channel, settings, outcome and reason code (#12948):
         * never a phone number, an address or a name.
         */
        notificationDelivery: JSON.parse(
          JSON.stringify(await notificationDeliveryRead),
        ) as JSONObject | null,
        /*
         * The outbound proxy, as host:port and never its user name or
         * password, NO_PROXY, and what goes directly whatever NO_PROXY says
         * (#12973).
         */
        outboundProxy: JSON.parse(
          JSON.stringify(OutboundProxySummary.read()),
        ) as JSONObject,
        /*
         * The certificate authorities of your own the server trusts, from
         * the file NODE_EXTRA_CA_CERTS names: each one's subject, issuer,
         * expiry and fingerprint, never the file's contents (#12974).
         */
        trustedCaCertificates: JSON.parse(
          JSON.stringify(TrustedCaCertificates.read()),
        ) as JSONObject,
        twilioCallbacks: JSON.parse(
          JSON.stringify(await twilioCallbacksRead),
        ) as JSONObject | null,
        visitorAddresses,
        globalProbesBehind: JSON.parse(
          JSON.stringify(globalProbesBehind),
        ) as JSONArray,
        probeWorkRefusals: probeWorkRefusals
          ? (JSON.parse(JSON.stringify(probeWorkRefusals)) as JSONObject)
          : null,
        probeFleetDiagnostics: probeFleetDiagnostics
          ? (JSON.parse(JSON.stringify(probeFleetDiagnostics)) as JSONObject)
          : null,
        postgresSessionDiagnostics: getRedactedPostgresSessionDiagnostics(),
        postgresReadReplica,
        tlsCertificates,
        // Without the settings' fingerprints, which never leave the server (#12772).
        processes: processes
          ? (JSON.parse(
              JSON.stringify(ProcessHealthUtil.withoutFingerprints(processes)),
            ) as JSONObject)
          : null,
        versions: versions
          ? (JSON.parse(JSON.stringify(versions)) as JSONObject)
          : null,
        components: {
          postgres: postgresStats,
          clickhouse: clickhouseStats,
          /*
           * Stays `redis` deliberately. This is a wire key, not display text:
           * the admin dashboard reads summary["redis"] / data["redis"], and the
           * shape is published in the API reference. The engine underneath it is
           * Valkey.
           */
          redis: redisStats,
          ...(queueRedisStats ? { queueRedis: queueRedisStats } : {}),
          queues: queueStats,
        },
        migrations,
        queueDiagnostics,
        postgresDiagnostics,
        postgresClusterHealth,
        clickhouseDiagnostics,
        clickhouseTelemetryIngestion,
        // When OneUptime was not receiving, and the telemetry it lost, over the last month (#12761).
        receivingHistory,
        logs,
        history: await historyRead,
        postgres: postgresSchema,
        clickhouse: clickhouseSchema,
      };

      return await sendSupportBundle(req, res, bundle);
    } catch (err) {
      return next(err);
    }
  };
}

// The Admin Dashboard's download: a master admin's session, or the master API key.
router.get(
  "/support-bundle",
  MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
  answerSupportBundle(),
);

/*
 * `npm run doctor -- --bundle` and `./diagnose.sh --bundle`, with the
 * cluster key, as the doctor's POST takes it: the same bundle, asked on the
 * server itself, so it comes when no one can sign in - PostgreSQL down, or
 * no master admin at hand (#12797).
 */
router.post(
  "/support-bundle",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  answerSupportBundle(),
);

/*
 * ---------------------------------------------------------------------------
 * Live dashboard fallbacks
 *
 * The live OneUptime Health dashboards (the overview, background queues and
 * their failed jobs, Valkey, the ClickHouse cluster, telemetry ingestion, the
 * Postgres cluster and live Postgres activity) are
 * part of the OneUptime Enterprise Edition and are served by the enterprise
 * module's router, which App/Index.ts mounts ahead of this one. These routes
 * answer the same GET paths when that router is not there - the Community
 * Edition - with a 402 instead of a 404, so the admin dashboard and API
 * callers can say why. Each keeps the middleware the enterprise route uses,
 * so nobody learns anything about the edition without the same credentials,
 * and nothing here touches a datastore.
 * ---------------------------------------------------------------------------
 */

export const HEALTH_DASHBOARD_PATHS: ReadonlyArray<string> = [
  "/overview",
  "/queues",
  "/queues/:queueName/failed-jobs",
  "/redis",
  "/clickhouse-cluster",
  "/clickhouse-telemetry-ingestion",
  "/clickhouse-telemetry-ingestion-by-project",
  "/postgres-cluster",
  "/postgres-activity",
];

/*
 * Live Postgres activity returns statement text, so - like the query console -
 * it takes a signed-in master admin only, never the static master API key.
 * Every other dashboard path also accepts the master API key.
 */
export const JWT_ONLY_HEALTH_DASHBOARD_PATHS: ReadonlyArray<string> = [
  "/postgres-activity",
];

export const HEALTH_DASHBOARD_UNAVAILABLE_MESSAGE: string =
  "The OneUptime Health dashboards are provided by the OneUptime Enterprise Edition module, " +
  "which did not serve this request. Check the server log for enterprise module errors.";

// Both master-admin middlewares share this signature.
export type HealthDashboardMiddleware =
  typeof MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware;

export const getHealthDashboardMiddleware: (
  path: string,
) => HealthDashboardMiddleware = (path: string): HealthDashboardMiddleware => {
  return JWT_ONLY_HEALTH_DASHBOARD_PATHS.includes(path)
    ? MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware
    : MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware;
};

for (const healthDashboardPath of HEALTH_DASHBOARD_PATHS) {
  router.get(
    healthDashboardPath,
    getHealthDashboardMiddleware(healthDashboardPath),
    async (
      _req: ExpressRequest,
      _res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        // The Community Edition and license answers, with their own messages.
        await EnterpriseEdition.assertFeatureAvailable(
          EnterpriseFeature.InstanceHealth,
        );

        // Enterprise is loaded and licensed, yet its dashboards did not answer.
        throw new PaymentRequiredException(
          HEALTH_DASHBOARD_UNAVAILABLE_MESSAGE,
        );
      } catch (err) {
        return next(err);
      }
    },
  );
}

/*
 * ---------------------------------------------------------------------------
 * Query console fallbacks
 *
 * The query console (POST /query/postgres, /query/clickhouse, /query/redis) is
 * part of the OneUptime Enterprise Edition and is served by the enterprise
 * module's router, which App/Index.ts mounts ahead of this one. These routes
 * answer the same paths when that router is not there - the Community Edition
 * - with a 402 instead of a 404, so the admin dashboard can say why. They keep
 * the console's JWT-only master-admin middleware: nobody learns anything about
 * the edition without a master-admin session.
 * ---------------------------------------------------------------------------
 */

export const QUERY_CONSOLE_PATHS: ReadonlyArray<string> = [
  "/query/postgres",
  "/query/clickhouse",
  "/query/redis",
];

export const QUERY_CONSOLE_UNAVAILABLE_MESSAGE: string =
  "The OneUptime Health query console is provided by the OneUptime Enterprise Edition module, " +
  "which did not serve this request. Check the server log for enterprise module errors.";

for (const queryConsolePath of QUERY_CONSOLE_PATHS) {
  router.post(
    queryConsolePath,
    MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    async (
      _req: ExpressRequest,
      _res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        // The Community Edition and license answers, with their own messages.
        await EnterpriseEdition.assertFeatureAvailable(
          EnterpriseFeature.InstanceHealth,
        );

        // Enterprise is loaded and licensed, yet its console did not answer.
        throw new PaymentRequiredException(QUERY_CONSOLE_UNAVAILABLE_MESSAGE);
      } catch (err) {
        return next(err);
      }
    },
  );
}

export default router;
