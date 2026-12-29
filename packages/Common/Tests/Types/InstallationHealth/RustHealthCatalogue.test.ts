import InstallationHealthUtil, {
  CLICKHOUSE_DISK_FIX_FREE_PERCENT,
  CLICKHOUSE_DISK_WARN_FREE_PERCENT,
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_BEHIND_BY,
  INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
  INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON,
  INSTALLATION_HEALTH_CHECK_ADMIN_PATHS,
  INSTALLATION_HEALTH_CHECK_TITLES,
  INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX_ON,
  INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_QUEUED_FILES,
  INSTALLATION_HEALTH_CLICKHOUSE_INSERTS_KEPT_WORDS,
  INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_SESSION_EXPIRED_WORDS,
  INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_TABLES,
  INSTALLATION_HEALTH_CUSTOM_CHANNEL_PAGES_EVERYONE_WORDS,
  INSTALLATION_HEALTH_CUSTOM_DOMAINS,
  INSTALLATION_HEALTH_EMAILS,
  INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS,
  INSTALLATION_HEALTH_GLOBAL_RUNNER_SILENT_WITH_OTHERS_WORDS,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS,
  INSTALLATION_HEALTH_LICENSE_GRACE_WORDS,
  INSTALLATION_HEALTH_MESSAGING_CHANNEL_CREDENTIALS_REFUSED_WORDS,
  INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS,
  INSTALLATION_HEALTH_MONITORS,
  INSTALLATION_HEALTH_MONITORS_CHECKED_BY_NO_OTHER_PROBE,
  INSTALLATION_HEALTH_MONITORS_CHECKED_FROM_FEWER_PROBES,
  INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES,
  INSTALLATION_HEALTH_NETWORK_WORDS,
  INSTALLATION_HEALTH_ON_CALL_PAGES,
  INSTALLATION_HEALTH_ON_CALL_POLICY_RUNS,
  INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
  INSTALLATION_HEALTH_PROBES,
  INSTALLATION_HEALTH_SECONDS,
  INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS,
  INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS,
  INSTALLATION_HEALTH_SLOW_PING_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRED_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRING_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
  INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE,
  INSTALLATION_HEALTH_TLS_NOT_ISSUED_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_NOT_ISSUED_WORDS,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
  INSTALLATION_HEALTH_UNCHECKED_FIX,
  INSTALLATION_HEALTH_UNCHECKED_WORDS,
  INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX,
  INSTALLATION_HEALTH_WORDS,
  INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON,
  InstallationHealthCheck,
  InstallationHealthFindingId,
  InstallationHealthUncheckedReason,
  QUEUE_BACKLOG_LIMIT,
  SERVED_CERTIFICATE_UNNAMED_ISSUER,
  TLS_CERT_REPEATED_FAILURE_FIX_COUNT,
  TLS_REASON_LENGTH,
  INSTALLATION_HEALTH_LIVE_UPDATES_CONNECTIONS,
  INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS,
  INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX,
  INSTALLATION_HEALTH_SETUP_FIX,
  INSTALLATION_HEALTH_COMPOSE_PROBE_FIX,
  INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON,
  INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS,
  INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX,
  INSTALLATION_HEALTH_ABOUT_DEVICES,
  INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX,
  INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON,
} from "../../../Types/InstallationHealth/InstallationHealth";
import DatastoreErrorsUtil, {
  INSTALLATION_HEALTH_DATASTORE_ERROR_FIXES,
  INSTALLATION_HEALTH_DATASTORE_ERROR_WORDS,
  INSTALLATION_HEALTH_DATASTORE_TOO_MANY_CLIENTS_FIXES,
  INSTALLATION_HEALTH_POSTGRES_POOL_FULL_WORDS,
  InstallationHealthDatastoreErrorKind,
  InstallationHealthPingedDatastore,
} from "../../../Types/InstallationHealth/DatastoreErrors";
import { InstallKindWords } from "../../../Types/InstallationHealth/InstallKindWords";
import {
  WORKSPACE_APP_GUIDES,
  WORKSPACE_APP_PROBLEM_WORDS,
  WORKSPACE_APP_TITLES,
  WorkspaceApp,
  WorkspaceAppProblem,
} from "../../../Types/Workspace/WorkspaceAppHealth";
import {
  INSTALLATION_HEALTH_BREAKING_CHANGES,
  INSTALLATION_HEALTH_UPDATE_WORDS,
} from "../../../Types/InstallationHealth/UpdateAvailableHealth";
import {
  PROCESS_HEAP_PRESSURE_WORDS,
  PROCESS_LOG_FIXES,
  PROCESS_MEMORY_FIXES,
  PROCESS_MIXED_VERSIONS_BESIDE_NODE_WORDS,
  PROCESS_MIXED_VERSIONS_FIXES,
  PROCESS_RESTART_TIMES,
  PROCESS_RESTARTING_WORDS,
  PROCESS_SETTINGS_DIFFER_FIXES,
} from "../../../Types/InstallationHealth/ProcessHealth";
import { SERVED_CERTIFICATE_WARNING_DAYS } from "../../../Types/InstallationHealth/ServedCertificate";
import { CLOCK_SKEW_BEHIND_WORDS } from "../../../Types/InstallationHealth/ClockSkew";
import { HOST_CHECKS_EVERY } from "../../../Types/InstallationHealth/HostChecks";
import {
  TWILIO_CALLBACK_KEYS,
  TWILIO_CALLBACKS_NOT_REACHING_WORDS,
  TWILIO_CALLBACKS_REFUSED_WORDS,
  TwilioCallbackKey,
} from "../../../Types/InstallationHealth/TwilioCallbacks";
import {
  INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX,
  INSTALLATION_HEALTH_CUSTOM_PROBE_FIX,
  INSTALLATION_HEALTH_HELM_PROBE_FIX,
  INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX,
} from "../../../Types/InstallationHealth/ProbeFixOnDeployment";
import {
  PROBE_REPLICA_DEGRADED_FIX,
  PROBE_REPLICA_DEGRADED_ID_PARTS,
  PROBE_REPLICA_DEGRADED_KINDS,
  PROBE_REPLICA_DEGRADED_WORDS,
  PROBE_REPLICA_DROPPED_RESULTS,
  ProbeReplicaDegradedKind,
} from "../../../Types/InstallationHealth/ProbeReplicaDegraded";
import { PROBE_CLOCK_SKEW_AHEAD_WORDS } from "../../../Types/Probe/ProbeClockSkew";
import { PROBE_EGRESS_LOST_NOT_HOLDING_WORDS } from "../../../Types/Probe/ProbeEgress";
import {
  INSTALLATION_HEALTH_ACTION_DONE_WORDS,
  INSTALLATION_HEALTH_ACTION_WORDS,
} from "../../../Types/InstallationHealth/InstallationHealthActions";
import {
  INSTALLATION_HEALTH_MIGRATIONS,
  INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS,
} from "../../../Types/InstallationHealth/DatabaseAheadHealth";
import {
  INSTALLATION_HEALTH_ACTION_AUDIT_WORDS,
  CLICKHOUSE_PRUNING_LOG_WORDS,
  INSTANCE_HEALTH_LOG_WHO,
  RAISED_LOG_LEVEL_AUDIT_SERVICES,
  RAISED_LOG_LEVEL_AUDIT_WORDS,
} from "../../../Types/InstallationHealth/InstanceHealthLogWords";
import {
  INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS,
  INSTALLATION_HEALTH_QUEUE_JOB_FAILURES,
  QUEUE_JOB_FAILURES_FAILING_COUNT,
  QUEUE_JOB_FAILURES_RECENT_MS,
} from "../../../Types/InstallationHealth/QueueJobFailuresHealth";
import {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS,
  INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
  INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX as INSTALLATION_HEALTH_QUEUE_WORKERS_BACKLOG_FIX,
  INSTALLATION_HEALTH_SCHEDULED_JOBS,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";
import {
  INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX,
  INSTALLATION_HEALTH_QUEUE_WAITED_WORDS,
  INSTALLATION_HEALTH_TELEMETRY_QUEUE_LOSING_WORDS,
} from "../../../Types/InstallationHealth/QueueBacklog";
import { INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX } from "../../../Types/InstanceCapacity/PgBouncerPools";
import {
  QUEUE_JOBS_SETTINGS,
  QueueJobsSetting,
} from "../../../Types/InstanceCapacity/QueueWait";
import {
  INSTALLATION_HEALTH_POSTGRES_DEAD_ROWS,
  INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS,
  INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS,
  INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
  INSTALLATION_HEALTH_POSTGRES_QUERIES,
  INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS,
  INSTALLATION_HEALTH_POSTGRES_TRANSACTION_IDS,
} from "../../../Types/InstallationHealth/PostgresFindings";
import {
  INSTALLATION_HEALTH_POSTGRES_DISK_FIXES,
  INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX,
  INSTALLATION_HEALTH_POSTGRES_DISK_WORDS,
  INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX,
} from "../../../Types/InstallationHealth/PostgresDisk";
import {
  NOT_RECEIVING_ONGOING_FIX_ON,
  NOT_RECEIVING_TIMES,
  NOT_RECEIVING_WORDS,
  TELEMETRY_LOST_QUEUES_WORDS,
  TELEMETRY_LOST_WORDS,
} from "../../../Types/InstallationHealth/ReceivingHistory";
import {
  INSTALLATION_HEALTH_SCHEDULED_JOB_COUNT,
  INSTALLATION_HEALTH_SCHEDULED_JOB_FAILING_WORDS,
  INSTALLATION_HEALTH_SCHEDULED_JOB_NOT_RUNNING_WORDS,
  INSTALLATION_HEALTH_SCHEDULED_JOB_RUNS,
  INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS,
} from "../../../Types/InstallationHealth/ScheduledJobsHealth";
import {
  TELEMETRY_REFUSED_MORE_PROJECTS,
  VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS,
} from "../../../Types/InstallationHealth/TelemetryRefusals";
import {
  INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS,
  INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT,
  INSTALLATION_HEALTH_VALKEY_RESTARTED,
} from "../../../Types/InstallationHealth/ValkeyFindings";
import {
  INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX_ON,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_WORDS,
} from "../../../Types/InstallationHealth/SelfHeartbeatHealth";
import {
  INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS,
  INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS,
} from "../../../Types/InstallationHealth/TrustedCaCertificatesHealth";
import { GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS } from "../../../Types/Probe/GlobalProbesDisconnected";
import { ADDRESS_CHECK_FINDING_WORDS } from "../../../Types/InstallationHealth/AddressCheckFindings";
import {
  PROXY_FIXES,
  PROXY_FIXES_ON_QUICKSTART,
  ProxyFixWords,
} from "../../../Types/InstallationHealth/ProxyFixes";
import {
  DatastoreEndOfLife,
  DatastoreSupport,
  END_OF_LIFE_WARNING_MONTHS,
  SUPPORTED_DATASTORE_VERSIONS,
} from "../../../Types/Datastore/SupportedVersions";
import {
  DATASTORE_VERSION_WORDS,
  DATASTORE_VERSIONS_GUIDE,
} from "../../../Types/InstallationHealth/DatastoreVersionHealth";
import { INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES } from "../../../Types/InstallationHealth/QueueFailedJobsHealth";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { getClickhouseTableTitle } from "../../../Types/AnalyticsDatabase/ClickhouseReplicationHealth";
import {
  GLOBAL_PROBE_RELEASE_FIXES,
  GLOBAL_PROBE_RELEASE_WORDS,
} from "../../../Types/InstallationHealth/ComponentVersions";
import {
  INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS,
  INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS,
  INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX,
  INSTALLATION_HEALTH_UPGRADE_STUCK_FIX,
  INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS,
} from "../../../Types/InstallationHealth/UpgradeHealth";
import {
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_ERROR_FIX_ON,
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS,
} from "../../../Types/InstallationHealth/MigrationStepsHealth";
import { PRESET_TITLES } from "../../../Types/Product/ServerProducts";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerInstallKind";
import {
  SERVER_SETUP_ADMIN_PATHS,
  SERVER_SETUP_BACKUP_SCRIPT_WORDS,
  SERVER_SETUP_CHECKS,
  SERVER_SETUP_STATUS_WORDS,
  ServerSetupCheckDefinition,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  getBackupScheduleStopWords,
  ServerSetupBackupScheduleStop,
} from "../../../Types/ServerSetup/ServerSetupBackupSchedule";
import { SERVER_SETUP_KUBERNETES_BACKUP_WORDS } from "../../../Types/ServerSetup/ServerSetupKubernetesBackups";
import { SERVER_SETUP_RESTORE_CHECK_WORDS } from "../../../Types/ServerSetup/ServerSetupRestoreChecks";
import { SERVER_SETUP_BROWSER_PUSH_WORDS } from "../../../Types/ServerSetup/ServerSetupBrowserPushWords";
import { SERVER_SETUP_CREDENTIALS_WORDS } from "../../../Types/ServerSetup/ServerSetupCredentialsWords";
import { SERVER_SETUP_UNDELIVERED_WORDS } from "../../../Types/ServerSetup/ServerSetupUndeliveredWords";
import {
  INSTALLATION_HEALTH_MASTER_ADMINS,
  MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS,
} from "../../../Types/ServerSetup/MasterAdminTwoFactor";
import { INSTALLATION_HEALTH_SETUP_REASON_WORDS } from "../../../Types/InstallationHealth/InstallationHealthSetupReason";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST SERVER WORDS ITS FINDINGS AS THIS CATALOGUE DOES (#14399).
 *
 * The Admin Dashboard reads OneUptime Health's answer with
 * InstallationHealthUtil.parseAnswer, which keeps a finding only with its
 * `title` and `words`, and translates both by the key they are: words the
 * catalogue does not hold are shown untranslated, and a finding without them
 * is left out. The Rust server (ou-admin) writes each finding from its own
 * copy of the catalogue - every finding's title, words, fix and guide, each
 * check's title, why a check could not run, the words its findings, fixes
 * and Instance Logs entries choose between, the pages and guides they link
 * to, and the limits they are judged by - kept in
 * rust/crates/ou-admin/src/health_catalogue.json, which it builds in.
 *
 * This holds that file to the catalogue: a finding, a check or a sentence
 * added or changed here fails this until the file is written again -
 * UPDATE_RUST_HEALTH_CATALOGUE=1 npx jest RustHealthCatalogue writes it.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(__dirname, "../../../../..");
const RUST_CATALOGUE_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "rust/crates/ou-admin/src/health_catalogue.json",
);

// Where the ingress serves your own certificate for HOST: its words where they differ, and its fix.
type OwnCertificateWords = {
  words?: string | undefined;
  fix: string;
  fixOn?: InstallKindWords | undefined;
};

type CatalogueEntry = {
  title: string;
  words: string;
  fix: string;
  fixOn?: Record<string, string>;
  guide: string;
  guideOn?: Record<string, string>;
};

const sortedObject: <T>(entries: Array<[string, T]>) => Record<string, T> = <T>(
  entries: Array<[string, T]>,
): Record<string, T> => {
  const sorted: Array<[string, T]> = [...entries].sort(
    (left: [string, T], right: [string, T]): number => {
      return left[0] < right[0] ? -1 : left[0] > right[0] ? 1 : 0;
    },
  );
  return Object.fromEntries(sorted) as Record<string, T>;
};

/*
 * A finding's words by case, each with its own fix: `session` is what it
 * says, `sessionFix` what to do (in_words_of in postgres_health.rs).
 */
const wordsWithFixes: (
  cases: Readonly<Record<string, { words: string; fix: string }>>,
) => Record<string, string> = (
  cases: Readonly<Record<string, { words: string; fix: string }>>,
): Record<string, string> => {
  return Object.fromEntries(
    Object.entries(cases).flatMap(
      ([name, said]: [string, { words: string; fix: string }]): Array<
        [string, string]
      > => {
        return [
          [name, said.words],
          [`${name}Fix`, said.fix],
        ];
      },
    ),
  );
};

/*
 * The fix for the proxy in front of OneUptime (ProxyFixes), by
 * "<kind>.<proxy>", and "<kind>.any" where the address check named no proxy
 * (address_check_findings.rs).
 */
const proxyFixWords: (
  fixes: Readonly<Partial<Record<string, ProxyFixWords>>>,
) => Record<string, string> = (
  fixes: Readonly<Partial<Record<string, ProxyFixWords>>>,
): Record<string, string> => {
  return Object.fromEntries(
    Object.entries(fixes).flatMap(
      ([kind, words]: [string, ProxyFixWords | undefined]): Array<
        [string, string]
      > => {
        if (!words) {
          return [];
        }

        return [
          [`${kind}.any`, words.any],
          ...Object.entries(words.byProxy).map(
            ([proxy, fix]: [string, string | undefined]): [string, string] => {
              return [`${kind}.${proxy}`, fix || ""];
            },
          ),
        ];
      },
    ),
  );
};

// A fix in each install's own words, and in the ones any install reads.
const installWords: (words: {
  both: string;
  byInstallKind: Readonly<Partial<Record<ServerInstallKind, string>>>;
}) => Record<string, string> = (words: {
  both: string;
  byInstallKind: Readonly<Partial<Record<ServerInstallKind, string>>>;
}): Record<string, string> => {
  return sortedObject([
    ["both", words.both],
    ...(Object.entries(words.byInstallKind) as Array<[string, string]>),
  ]);
};

type InstallWordsEntry = [string, Record<string, string>];

/*
 * What to do when a datastore does not answer its ping, by what its error
 * was, and the settings the fix names for that datastore (DatastoreErrors).
 */
const datastoreErrorFixes: () => Array<InstallWordsEntry> =
  (): Array<InstallWordsEntry> => {
    // The queues have no Valkey of their own on this server: it keeps jobs in PostgreSQL.
    const datastores: Array<InstallationHealthPingedDatastore> = [
      InstallationHealthPingedDatastore.Postgres,
      InstallationHealthPingedDatastore.Clickhouse,
      InstallationHealthPingedDatastore.Valkey,
    ];
    const installKinds: Array<ServerInstallKind> = [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.DockerComposeQuickstart,
      ServerInstallKind.Kubernetes,
    ];

    return [
      ...Object.entries(INSTALLATION_HEALTH_DATASTORE_ERROR_FIXES).map(
        ([kind, said]: [
          string,
          { both: string; byInstallKind?: InstallKindWords | undefined },
        ]): InstallWordsEntry => {
          return [
            `datastoreError.${kind}`,
            installWords({
              both: said.both,
              byInstallKind: said.byInstallKind || {},
            }),
          ];
        },
      ),
      ...datastores.map(
        (datastore: InstallationHealthPingedDatastore): InstallWordsEntry => {
          const said: {
            both: string;
            byInstallKind?: InstallKindWords | undefined;
          } = INSTALLATION_HEALTH_DATASTORE_TOO_MANY_CLIENTS_FIXES[datastore];

          return [
            `datastoreTooManyClients.${datastore}`,
            installWords({
              both: said.both,
              byInstallKind: said.byInstallKind || {},
            }),
          ];
        },
      ),
      ...datastores.flatMap(
        (
          datastore: InstallationHealthPingedDatastore,
        ): Array<InstallWordsEntry> => {
          return Object.values(InstallationHealthDatastoreErrorKind).flatMap(
            (
              kind: InstallationHealthDatastoreErrorKind,
            ): Array<InstallWordsEntry> => {
              const settingsOn: (
                installKind: ServerInstallKind | null,
              ) => string = (installKind: ServerInstallKind | null): string => {
                return DatastoreErrorsUtil.getSettings({
                  datastore: datastore,
                  kind: kind,
                  installKind: installKind,
                });
              };
              const both: string = settingsOn(null);

              return both
                ? [
                    [
                      `datastoreSettings.${datastore}.${kind}`,
                      sortedObject([
                        ["both", both],
                        ...installKinds.map(
                          (
                            installKind: ServerInstallKind,
                          ): [string, string] => {
                            return [installKind, settingsOn(installKind)];
                          },
                        ),
                      ]),
                    ],
                  ]
                : [];
            },
          );
        },
      ),
    ];
  };

const catalogue: () => Record<string, unknown> = (): Record<
  string,
  unknown
> => {
  const findings: Array<[string, CatalogueEntry]> = (
    Object.values(InstallationHealthFindingId) as Array<string>
  ).map((id: string): [string, CatalogueEntry] => {
    const words: CatalogueEntry = INSTALLATION_HEALTH_WORDS[
      id as InstallationHealthFindingId
    ] as unknown as CatalogueEntry;
    const entry: CatalogueEntry = {
      title: words.title,
      words: words.words,
      fix: words.fix,
      guide: words.guide,
    };
    if (words.fixOn) {
      entry.fixOn = sortedObject(Object.entries(words.fixOn));
    }
    if (words.guideOn) {
      entry.guideOn = sortedObject(Object.entries(words.guideOn));
    }
    return [id, entry];
  });

  return {
    findings: sortedObject(findings),
    // Every check, in the order the catalogue lists them: the order a reader lists those that could not run.
    checks: (Object.values(InstallationHealthCheck) as Array<string>).map(
      (check: string): { check: string; title: string } => {
        return {
          check: check,
          title:
            INSTALLATION_HEALTH_CHECK_TITLES[check as InstallationHealthCheck],
        };
      },
    ),
    uncheckedWords: sortedObject(
      (Object.values(InstallationHealthUncheckedReason) as Array<string>).map(
        (reason: string): [string, string] => {
          return [
            reason,
            INSTALLATION_HEALTH_UNCHECKED_WORDS[
              reason as InstallationHealthUncheckedReason
            ],
          ];
        },
      ),
    ),
    uncheckedFix: sortedObject(
      Object.entries(INSTALLATION_HEALTH_UNCHECKED_FIX),
    ),
    // A ClickHouse disk short of room: what to do, by install kind (clickhouseDiskFix).
    clickhouseDiskFix: sortedObject(
      Object.entries({
        [ServerInstallKind.Kubernetes]:
          INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.kubernetes,
        [ServerInstallKind.DockerCompose]:
          INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerCompose,
        [ServerInstallKind.DockerComposeQuickstart]:
          INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerComposeQuickstart,
      }),
    ),
    actionDoneWords: sortedObject(
      Object.entries(INSTALLATION_HEALTH_ACTION_DONE_WORDS),
    ),
    actionWords: sortedObject(Object.entries(INSTALLATION_HEALTH_ACTION_WORDS)),
    actionAuditWords: sortedObject(
      Object.entries(INSTALLATION_HEALTH_ACTION_AUDIT_WORDS),
    ),
    adminPaths: sortedObject([
      ...Object.entries(INSTALLATION_HEALTH_ADMIN_PATHS),
      // The page each step of the server setup checklist is finished on (server_setup.rs).
      ...SERVER_SETUP_CHECKS.flatMap(
        (check: ServerSetupCheckDefinition): Array<[string, string]> => {
          return check.adminPath
            ? [[`setup.${check.id}`, check.adminPath]]
            : [];
        },
      ),
      // The pages the steps said in words of their own open (server_setup.rs).
      ...Object.entries(SERVER_SETUP_ADMIN_PATHS).map(
        ([name, path]: [string, string]): [string, string] => {
          return [`serverSetup.${name}`, path];
        },
      ),
    ]),
    // The page the finding of a check that could not run links to, by check.
    checkAdminPaths: sortedObject(
      Object.entries(INSTALLATION_HEALTH_CHECK_ADMIN_PATHS),
    ),
    guides: sortedObject([
      ...Object.entries(INSTALLATION_HEALTH_GUIDES),
      // The upgrade guide's versions OneUptime runs on, which the datastore version findings link to (datastore_versions.rs).
      ["datastoreSupportedVersions", DATASTORE_VERSIONS_GUIDE],
      // Each Slack and Microsoft Teams app's guide to what to do when it does not work (workspace_apps.rs).
      ...Object.values(WorkspaceApp).map(
        (app: WorkspaceApp): [string, string] => {
          return [`workspaceApp.${app}`, WORKSPACE_APP_GUIDES[app].fix];
        },
      ),
      // The guide of each step of the server setup checklist that has one (server_setup.rs).
      ...SERVER_SETUP_CHECKS.flatMap(
        (check: ServerSetupCheckDefinition): Array<[string, string]> => {
          return check.guidePath
            ? [[`setup.${check.id}`, check.guidePath]]
            : [];
        },
      ),
    ]),
    // The words a finding chooses between, by "<group>.<case>".
    words: sortedObject(
      Object.entries({
        noQueueWorkers: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS,
        // The queues no server works, and those the workers are behind on (queue_health.rs): each fix by who takes the jobs.
        noQueueWorkersFix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
        queueWaited: INSTALLATION_HEALTH_QUEUE_WAITED_WORDS,
        telemetryQueueLosing: INSTALLATION_HEALTH_TELEMETRY_QUEUE_LOSING_WORDS,
        queueBacklogFix: {
          ...INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX,
          worksHere: INSTALLATION_HEALTH_QUEUE_WORKERS_BACKLOG_FIX.worksHere,
          workerTier: INSTALLATION_HEALTH_QUEUE_WORKERS_BACKLOG_FIX.workerTier,
          criticalWorkers:
            INSTALLATION_HEALTH_QUEUE_WORKERS_BACKLOG_FIX.criticalWorkers,
          telemetryWriters:
            INSTALLATION_HEALTH_QUEUE_WORKERS_BACKLOG_FIX.telemetryWriters,
          telemetryWritersOnQuickstart:
            INSTALLATION_HEALTH_QUEUE_WORKERS_BACKLOG_FIX.telemetryWritersOnQuickstart,
        },
        backgroundJobsFailing:
          INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS,
        globalProbeDisconnected:
          INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS,
        instanceHealthLogWho: INSTANCE_HEALTH_LOG_WHO,
        // The Health log's rows about ClickHouse's automatic pruning (#13128).
        clickhousePruningLog: CLICKHOUSE_PRUNING_LOG_WORDS,
        // A raised log level's entries in Instance Logs, and the services they name (#12835).
        raisedLogLevelAudit: RAISED_LOG_LEVEL_AUDIT_WORDS,
        raisedLogLevelAuditServices: RAISED_LOG_LEVEL_AUDIT_SERVICES,
        // The issuer a TLS finding names for a certificate whose issuer names itself not.
        servedCertificate: { unnamedIssuer: SERVED_CERTIFICATE_UNNAMED_ISSUER },
        // PostgreSQL's health (postgres_health.rs): who holds a lock, what holds vacuum back, its disk.
        postgresLockWaits: wordsWithFixes(
          INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS,
        ),
        postgresLongTransaction: wordsWithFixes(
          INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS,
        ),
        postgresTableBloat: {
          neverVacuumed:
            INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.neverVacuumed,
          heldBySessionFix:
            INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.heldBy.session,
          heldByPreparedFix:
            INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.heldBy.prepared,
          heldBySlotFix:
            INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.heldBy.slot,
        },
        // Why a datastore did not answer its ping, by what its error was (datastore_failure.rs).
        datastoreError: {
          ...INSTALLATION_HEALTH_DATASTORE_ERROR_WORDS,
          [InstallationHealthDatastoreErrorKind.PoolExhausted]:
            INSTALLATION_HEALTH_POSTGRES_POOL_FULL_WORDS.withMax,
        },
        // One scheduled job that is wrong, or several (scheduled_jobs.rs).
        scheduledJobNotRunning:
          INSTALLATION_HEALTH_SCHEDULED_JOB_NOT_RUNNING_WORDS,
        scheduledJobFailing: INSTALLATION_HEALTH_SCHEDULED_JOB_FAILING_WORDS,
        scheduledJobSkipped: INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS,
        // Telemetry OneUptime accepted and lost, by why (receiving_history.rs).
        telemetryLost: Object.fromEntries(
          Object.entries(TELEMETRY_LOST_WORDS).map(
            ([reason, said]: [string, { words: string }]): [string, string] => {
              return [reason, said.words];
            },
          ),
        ),
        // A newer release, by what lies in between (update_available.rs).
        update: INSTALLATION_HEALTH_UPDATE_WORDS,
        // The Enterprise license, in its grace period or about to expire (enterprise_license.rs).
        enterpriseLicense: {
          grace: INSTALLATION_HEALTH_LICENSE_GRACE_WORDS,
          expiring: INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS,
        },
        // The server's processes (process_health.rs): how a host's last run ended, and each fix by install.
        processRestarting: {
          outOfMemory: PROCESS_RESTARTING_WORDS.outOfMemory,
          crashed: PROCESS_RESTARTING_WORDS.crashed,
          failedToStart: PROCESS_RESTARTING_WORDS.failedToStart,
        },
        processMemoryFix: PROCESS_MEMORY_FIXES,
        processLogFix: PROCESS_LOG_FIXES,
        processMixedVersions: {
          besideNode: PROCESS_MIXED_VERSIONS_BESIDE_NODE_WORDS,
        },
        processMixedVersionsFix: PROCESS_MIXED_VERSIONS_FIXES,
        processSettingsDifferFix: PROCESS_SETTINGS_DIFFER_FIXES,
        // The global probes' copies (probe_fleet.rs): each kind of trouble by its id's part, and each fix by how a probe is run.
        probeReplicaDegradedWords: Object.fromEntries(
          PROBE_REPLICA_DEGRADED_KINDS.map(
            (kind: ProbeReplicaDegradedKind): [string, string] => {
              return [
                PROBE_REPLICA_DEGRADED_ID_PARTS[kind],
                PROBE_REPLICA_DEGRADED_WORDS[kind],
              ];
            },
          ),
        ),
        probeReplicaDegradedFix: PROBE_REPLICA_DEGRADED_FIX,
        helmProbeFix: INSTALLATION_HEALTH_HELM_PROBE_FIX,
        customProbeFix: INSTALLATION_HEALTH_CUSTOM_PROBE_FIX,
        composeProbeMoreFix: INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX,
        quickstartProbeMoreFix: INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX,
        probeFleet: {
          clockSkewAhead: PROBE_CLOCK_SKEW_AHEAD_WORDS,
          egressLostNotHolding: PROBE_EGRESS_LOST_NOT_HOLDING_WORDS,
        },
        // Twilio's callbacks (twilio_callbacks.rs): each kind refused, and not arriving.
        twilioCallbacksRefused: Object.fromEntries(
          TWILIO_CALLBACK_KEYS.map(
            (key: TwilioCallbackKey): [string, string] => {
              return [key, TWILIO_CALLBACKS_REFUSED_WORDS[key].words];
            },
          ),
        ),
        twilioCallbacksNotReaching: {
          sms: TWILIO_CALLBACKS_NOT_REACHING_WORDS.sms,
          calls: TWILIO_CALLBACKS_NOT_REACHING_WORDS.calls,
          both: TWILIO_CALLBACKS_NOT_REACHING_WORDS.both,
        },
        // The Network check's findings (network_page.rs): each by what happened, and each feature's title.
        network: {
          refused: INSTALLATION_HEALTH_NETWORK_WORDS.refused,
          timedOut: INSTALLATION_HEALTH_NETWORK_WORDS.timedOut,
          noRoute: INSTALLATION_HEALTH_NETWORK_WORDS.noRoute,
          directFix: INSTALLATION_HEALTH_NETWORK_WORDS.directFix,
          tlsHandshake: INSTALLATION_HEALTH_NETWORK_WORDS.tlsHandshake.words,
          tlsHandshakeFix: INSTALLATION_HEALTH_NETWORK_WORDS.tlsHandshake.fix,
          dnsWithoutResolvers:
            INSTALLATION_HEALTH_NETWORK_WORDS.dnsWithoutResolvers.words,
          dnsWithoutResolversFix:
            INSTALLATION_HEALTH_NETWORK_WORDS.dnsWithoutResolvers.fix,
        },
        networkServices: INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES,
        // What the address check saw that its findings' words do not say (address_check_findings.rs).
        addressCheck: ADDRESS_CHECK_FINDING_WORDS,
        // The fix for the proxy in front of OneUptime, by what is wrong and the proxy the check named.
        proxyFix: proxyFixWords(PROXY_FIXES),
        proxyFixOnQuickstart: proxyFixWords(PROXY_FIXES_ON_QUICKSTART),
        // The Slack and Microsoft Teams apps (workspace_apps.rs): each problem's words, and each app's title.
        workspaceApp: Object.fromEntries(
          Object.values(WorkspaceAppProblem).map(
            (problem: WorkspaceAppProblem): [string, string] => {
              return [problem, WORKSPACE_APP_PROBLEM_WORDS[problem].words];
            },
          ),
        ),
        workspaceAppTitle: Object.fromEntries(
          Object.values(WorkspaceApp).map(
            (app: WorkspaceApp): [string, string] => {
              return [app, WORKSPACE_APP_TITLES[app]];
            },
          ),
        ),
        // The address mismatch's fix on each install (opened_address.rs).
        addressMismatchFix: INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX,
        // The live updates connections refused, by the reason behind most of them (realtime_connections.rs).
        realtimeConnectionErrors: {
          upgradeNotForwarded:
            INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS
              .upgradeNotForwarded.words,
          upgradeNotForwardedFix:
            INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS
              .upgradeNotForwarded.fix,
          unknownSession:
            INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS.unknownSession
              .words,
          unknownSessionFix:
            INSTALLATION_HEALTH_REALTIME_CONNECTION_ERRORS_WORDS.unknownSession
              .fix,
        },
        // A global probe behind, once how far is known (global_probes_behind.rs).
        probeBehindBy: INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS,
        // One behind on its network devices that is catching up (global_probes_behind.rs).
        probeDevicePollFix: {
          catchingUp: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.catchingUp,
        },
        // A global probe on another release than the server's, or whose replicas differ, and how to update it (global_probe_release.rs).
        globalProbeRelease: GLOBAL_PROBE_RELEASE_WORDS,
        globalProbeReleaseFix: GLOBAL_PROBE_RELEASE_FIXES,
        // A datastore's version past its end of life, and the move off one older than OneUptime runs on (datastore_versions.rs).
        datastoreVersion: {
          endOfLifeAfter: DATASTORE_VERSION_WORDS.endOfLife.wordsAfter,
          unsupportedFix: DATASTORE_VERSION_WORDS.unsupported.fix,
        },
        // An upgrade to a newer release that has not finished (upgrade_health.rs): its words and fixes by how it goes.
        upgradeInProgress: INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS,
        upgradeStuck: INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS,
        upgradeStuckFix: INSTALLATION_HEALTH_UPGRADE_STUCK_FIX,
        upgradeStoppedFix: INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX,
        upgradeRefused: INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS,
        // What the latest ClickHouse schema sync could not do (upgrade_health.rs).
        clickhouseSchema: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS,
        clickhouseSchemaFix: {
          dataMigrationsLeft:
            INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.dataMigrationsLeft,
        },
        postgresDisk: {
          usageWithSlot: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.usageWithSlot,
          // A write PostgreSQL refused for its full disk, and PostgreSQL stopped after one (postgres_health.rs).
          refused: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.refused,
          refusedWithSlot:
            INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.refusedWithSlot,
          stopped: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.stopped,
          chartFix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.chart,
          cnpgFix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.cnpg,
        },
        // The server setup checklist's steps (server_setup.rs): each one's title, and its words for each status.
        setupTitle: Object.fromEntries(
          SERVER_SETUP_CHECKS.map(
            (check: ServerSetupCheckDefinition): [string, string] => {
              return [check.id, check.title];
            },
          ),
        ),
        setupStatus: Object.fromEntries(
          Object.entries(SERVER_SETUP_STATUS_WORDS).flatMap(
            ([id, byStatus]: [string, Partial<Record<string, string>>]): Array<
              [string, string]
            > => {
              return Object.entries(byStatus).flatMap(
                ([status, words]: [string, string | undefined]): Array<
                  [string, string]
                > => {
                  return words ? [[`${id}.${status}`, words]] : [];
                },
              );
            },
          ),
        ),
        // The status lines that say more than a status (getStatusWords).
        setupBackupScript: SERVER_SETUP_BACKUP_SCRIPT_WORDS,
        setupBackupScheduleStop: Object.fromEntries(
          Object.values(ServerSetupBackupScheduleStop).map(
            (stop: ServerSetupBackupScheduleStop): [string, string] => {
              return [stop, getBackupScheduleStopWords(stop)];
            },
          ),
        ),
        setupKubernetesBackups: SERVER_SETUP_KUBERNETES_BACKUP_WORDS,
        setupRestoreChecks: SERVER_SETUP_RESTORE_CHECK_WORDS,
        setupBrowserPush: SERVER_SETUP_BROWSER_PUSH_WORDS,
        setupCredentials: SERVER_SETUP_CREDENTIALS_WORDS,
        setupUndelivered: SERVER_SETUP_UNDELIVERED_WORDS,
        masterAdminTwoFactorRequired: MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS,
        // A failing step's words with why (InstallationHealthSetupReason).
        setupReason: INSTALLATION_HEALTH_SETUP_REASON_WORDS,
      }).flatMap(
        ([group, cases]: [string, Record<string, string>]): Array<
          [string, string]
        > => {
          return Object.entries(cases).map(
            ([name, words]: [string, string]): [string, string] => {
              return [`${group}.${name}`, words];
            },
          );
        },
      ),
    ),
    sentences: sortedObject(
      Object.entries({
        selfHeartbeatRefused: INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
        // The same with 401 or 403: whoever watches requires a secret (#16330).
        selfHeartbeatSecretRefused:
          INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_WORDS,
        // What finishes a step of the server setup checklist (server_setup.rs).
        setupFix: INSTALLATION_HEALTH_SETUP_FIX,
        // A process of an older release, with a heap of its own.
        processHeapPressure: PROCESS_HEAP_PRESSURE_WORDS,
        // A datastore that took longer than its ping may.
        slowPing: INSTALLATION_HEALTH_SLOW_PING_WORDS.words,
        slowPingFix: INSTALLATION_HEALTH_SLOW_PING_WORDS.fix,
        databaseMigratedBy: INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS,
        unusedGlobalProbeFix: INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX,
        trustedCaNoCertificates:
          INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS,
        trustedCaExpiring: INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS,
        // HOST's certificate OneUptime orders (tlsCertificateFindings), with its last order's reason or without.
        tlsNotIssued: INSTALLATION_HEALTH_TLS_NOT_ISSUED_WORDS,
        tlsNotIssuedReason: INSTALLATION_HEALTH_TLS_NOT_ISSUED_REASON_WORDS,
        tlsExpiredReason: INSTALLATION_HEALTH_TLS_EXPIRED_REASON_WORDS,
        tlsRenewalFailing: INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
        tlsRenewalFailingReason:
          INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS,
        tlsExpiring: INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
        tlsExpiringReason: INSTALLATION_HEALTH_TLS_EXPIRING_REASON_WORDS,
        postgresMultixactWraparound:
          INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
        postgresIdleSlotFix: INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX,
        // PostgreSQL's read replica, answering, that failed reads (read_replica.rs).
        postgresReadReplicaFallback:
          INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
        clockSkewBehind: CLOCK_SKEW_BEHIND_WORDS,
        // The server's WhatsApp and Telegram, failing (extended_channels.rs).
        messagingChannelFailingSince:
          INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS,
        messagingChannelCredentialsRefused:
          INSTALLATION_HEALTH_MESSAGING_CHANNEL_CREDENTIALS_REFUSED_WORDS,
        // A custom channel that pages everyone, failing (custom_channels.rs).
        customChannelPagesEveryone:
          INSTALLATION_HEALTH_CUSTOM_CHANNEL_PAGES_EVERYONE_WORDS,
        // Valkey's health, of a server whose jobs are kept in PostgreSQL (valkey_health.rs).
        valkeyMemoryRefusingTelemetry: VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS,
        valkeyNoMemoryLimit: INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.words,
        valkeyEvictedLately:
          INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS.evicted,
        valkeyRefusedLately:
          INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS.refused,
        valkeyRestartedKept: INSTALLATION_HEALTH_VALKEY_RESTARTED.kept,
        valkeyRestartedKeptFix: INSTALLATION_HEALTH_VALKEY_RESTARTED.keptFix,
        clickhouseInsertsKept:
          INSTALLATION_HEALTH_CLICKHOUSE_INSERTS_KEPT_WORDS,
        clickhouseReadOnlySessionExpired:
          INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_SESSION_EXPIRED_WORDS,
        ownChecksCapacity: INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
        // A behind global probe's fix while App replicas refuse the probes their work (global_probes_behind.rs).
        probeWorkRefusedFix: INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX,
        globalRunnerSilentWithOthers:
          INSTALLATION_HEALTH_GLOBAL_RUNNER_SILENT_WITH_OTHERS_WORDS,
        telemetryLostQueues: TELEMETRY_LOST_QUEUES_WORDS,
        notReceivingSeveral: NOT_RECEIVING_WORDS.several,
        notReceivingOngoing: NOT_RECEIVING_WORDS.ongoing,
        notReceivingOngoingDatastoresFix:
          NOT_RECEIVING_WORDS.ongoingDatastoresFix,
      }),
    ),
    // Fixes each install has its own words for (getInstallKindWords).
    installWords: sortedObject<Record<string, string>>([
      // The secret whoever watches the heartbeat requires (check_self_heartbeat).
      [
        "selfHeartbeatSecretFix",
        installWords({
          both: INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX,
          byInstallKind: INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX_ON,
        }),
      ],
      [
        "bundledGlobalRunner",
        installWords({
          both: INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
          byInstallKind: INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON,
        }),
      ],
      // What to set when ClickHouse refuses OneUptime's password (clickhouse_insert_refusals.rs).
      [
        "clickhouseAuthenticationFix",
        installWords({
          both: INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
          byInstallKind: INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX_ON,
        }),
      ],
      [
        "postgresConnectionsBehindPgBouncer",
        installWords(INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX),
      ],
      [
        "postgresDiskExternal",
        installWords(INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.external),
      ],
      // PostgreSQL's full disk where the size of its volume is not known (postgres_health.rs).
      [
        "postgresDiskFull",
        installWords(INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX),
      ],
      [
        "valkeyNoMemoryLimit",
        installWords({
          both: INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fix,
          byInstallKind: INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fixOn,
        }),
      ],
      // A behind global probe that Docker Compose runs, by its own setting (global_probes_behind.rs).
      [
        "composeProbeFix.monitorChecks",
        installWords({
          both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.monitorChecks,
          byInstallKind: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.monitorChecks,
        }),
      ],
      [
        "composeProbeFix.devicePolls",
        installWords({
          both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePolls,
          byInstallKind: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.devicePolls,
        }),
      ],
      [
        "composeProbeFix.devicePollsOneCopy",
        installWords({
          both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePollsOneCopy,
          byInstallKind:
            INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.devicePollsOneCopy,
        }),
      ],
      // What a global probe behind on its network devices needs to keep up, on its one copy or more (global_probes_behind.rs).
      [
        "probeDevicePollFix.oneCopy",
        installWords({
          both: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy,
          byInstallKind: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON.oneCopy,
        }),
      ],
      [
        "probeDevicePollFix.copies",
        installWords({
          both: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies,
          byInstallKind: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON.copies,
        }),
      ],
      // A ClickHouse schema sync an error stopped: what runs it again (upgrade_health.rs).
      [
        "clickhouseSchemaErrorFix",
        installWords({
          both: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.error,
          byInstallKind: INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_ERROR_FIX_ON,
        }),
      ],
      [
        "notReceivingOngoing",
        installWords({
          both: NOT_RECEIVING_WORDS.ongoingFix,
          byInstallKind: NOT_RECEIVING_ONGOING_FIX_ON,
        }),
      ],
      ...Object.entries(TELEMETRY_LOST_WORDS).map(
        ([reason, said]: [
          string,
          { fix: string; fixOn?: InstallKindWords | undefined },
        ]): [string, Record<string, string>] => {
          return [
            `telemetryLost.${reason}`,
            installWords({ both: said.fix, byInstallKind: said.fixOn || {} }),
          ];
        },
      ),
      // Each Slack and Microsoft Teams problem's fix, and the quickstart's own (workspace_apps.rs).
      ...Object.values(WorkspaceAppProblem).map(
        (problem: WorkspaceAppProblem): [string, Record<string, string>] => {
          return [
            `workspaceAppFix.${problem}`,
            installWords({
              both: WORKSPACE_APP_PROBLEM_WORDS[problem].fix,
              byInstallKind:
                INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON[problem] || {},
            }),
          ];
        },
      ),
      ...datastoreErrorFixes(),
    ]),
    // What gives the background jobs more room, by install kind and who runs them (getQueueJobsSetting).
    queueJobsSettings: sortedObject(
      Object.entries(QUEUE_JOBS_SETTINGS).map(
        ([installKind, settings]: [
          string,
          Readonly<Record<string, QueueJobsSetting>>,
        ]): [string, Record<string, QueueJobsSetting>] => {
          return [installKind, sortedObject(Object.entries(settings))];
        },
      ),
    ),
    // HOST's TLS fix by what its last order failed on (INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE).
    tlsFixByCause: sortedObject(
      Object.entries(INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE).flatMap(
        ([cause, fix]: [string, string | undefined]): Array<
          [string, string]
        > => {
          return fix ? [[cause, fix]] : [];
        },
      ),
    ),
    // The certificate people get at HOST, by what was read (servedCertificateFindings): how much it asks, its words and its fix.
    servedCertificate: sortedObject(
      Object.entries(INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS).flatMap(
        ([state, words]: [
          string,
          { level: string; words: string; fix: string } | null,
        ]): Array<[string, { level: string; words: string; fix: string }]> => {
          return words
            ? [
                [
                  state,
                  { level: words.level, words: words.words, fix: words.fix },
                ],
              ]
            : [];
        },
      ),
    ),
    // The same, where the ingress serves your own certificate for HOST: its words where they differ, and its fix by install kind.
    servedOwnCertificate: sortedObject(
      Object.entries(INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS).flatMap(
        ([state, words]: [string, OwnCertificateWords | undefined]): Array<
          [string, Record<string, unknown>]
        > => {
          if (!words) {
            return [];
          }
          return [
            [
              state,
              {
                ...(words.words ? { words: words.words } : {}),
                fix: words.fix,
                ...(words.fixOn
                  ? {
                      fixOn: sortedObject(
                        Object.entries(words.fixOn) as Array<[string, string]>,
                      ),
                    }
                  : {}),
              },
            ],
          ];
        },
      ),
    ),
    plurals: sortedObject(
      Object.entries({
        scheduledJobs: INSTALLATION_HEALTH_SCHEDULED_JOBS,
        queueJobFailures: INSTALLATION_HEALTH_QUEUE_JOB_FAILURES,
        migrations: INSTALLATION_HEALTH_MIGRATIONS,
        // Custom domains whose certificates do not renew (custom_domain_renewals.rs).
        customDomains: INSTALLATION_HEALTH_CUSTOM_DOMAINS,
        monitorsCheckedByNoOtherProbe:
          INSTALLATION_HEALTH_MONITORS_CHECKED_BY_NO_OTHER_PROBE,
        monitorsCheckedFromFewerProbes:
          INSTALLATION_HEALTH_MONITORS_CHECKED_FROM_FEWER_PROBES,
        seconds: INSTALLATION_HEALTH_SECONDS,
        minutes: INSTALLATION_HEALTH_BEHIND_BY.minute,
        hours: INSTALLATION_HEALTH_BEHIND_BY.hour,
        days: INSTALLATION_HEALTH_BEHIND_BY.day,
        postgresQueries: INSTALLATION_HEALTH_POSTGRES_QUERIES,
        postgresTransactionIds: INSTALLATION_HEALTH_POSTGRES_TRANSACTION_IDS,
        postgresDeadRows: INSTALLATION_HEALTH_POSTGRES_DEAD_ROWS,
        notReceivingTimes: NOT_RECEIVING_TIMES,
        clickhouseReadOnlyTables:
          INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_TABLES,
        clickhouseQueuedFiles: INSTALLATION_HEALTH_CLICKHOUSE_QUEUED_FILES,
        scheduledJobRuns: INSTALLATION_HEALTH_SCHEDULED_JOB_RUNS,
        severalScheduledJobs: INSTALLATION_HEALTH_SCHEDULED_JOB_COUNT,
        breakingChanges: INSTALLATION_HEALTH_BREAKING_CHANGES,
        processRestarts: PROCESS_RESTART_TIMES,
        onCallPages: INSTALLATION_HEALTH_ON_CALL_PAGES,
        // The policy runs that did not start, and the server's own emails (delivery_ledger.rs).
        onCallPolicyRuns: INSTALLATION_HEALTH_ON_CALL_POLICY_RUNS,
        emails: INSTALLATION_HEALTH_EMAILS,
        twilioRefusedKeypad:
          TWILIO_CALLBACKS_REFUSED_WORDS[TwilioCallbackKey.Keypad],
        twilioRefusedCallStatus:
          TWILIO_CALLBACKS_REFUSED_WORDS[TwilioCallbackKey.CallStatus],
        twilioRefusedCallAnsweringMachine:
          TWILIO_CALLBACKS_REFUSED_WORDS[
            TwilioCallbackKey.CallAnsweringMachine
          ],
        twilioRefusedSmsStatus:
          TWILIO_CALLBACKS_REFUSED_WORDS[TwilioCallbackKey.SmsStatus],
        twilioUnansweredSms: TWILIO_CALLBACKS_NOT_REACHING_WORDS.smsCount,
        twilioUnansweredCalls: TWILIO_CALLBACKS_NOT_REACHING_WORDS.callsCount,
        // How often a scheduled doctor runs (host_checks.rs, HostChecksUtil.getEvery).
        hostChecksEveryMinute: HOST_CHECKS_EVERY.minute,
        hostChecksEveryHour: HOST_CHECKS_EVERY.hour,
        probeDroppedResults: PROBE_REPLICA_DROPPED_RESULTS,
        monitors: INSTALLATION_HEALTH_MONITORS,
        // The probes App replicas refused their work (probe_work_refusals.rs).
        probes: INSTALLATION_HEALTH_PROBES,
        // The live updates connections refused, or opened on long-polling (realtime_connections.rs).
        liveUpdatesConnections: INSTALLATION_HEALTH_LIVE_UPDATES_CONNECTIONS,
        // How many devices a global probe polls a minute, or needs to (global_probes_behind.rs).
        aboutDevices: INSTALLATION_HEALTH_ABOUT_DEVICES,
        // The audit log entries ClickHouse did not store, a failed job each at least (health_findings.rs).
        auditLogEntries: INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES,
        // The master admins a password alone signs in, or who have yet to set it up (server_setup.rs).
        masterAdmins: INSTALLATION_HEALTH_MASTER_ADMINS,
        // The projects whose telemetry OneUptime refuses, past the named (telemetry_refusals.rs).
        telemetryRefusedMoreProjects: TELEMETRY_REFUSED_MORE_PROJECTS,
      }).map(
        ([name, words]: [string, { one: string; other: string }]): [
          string,
          { one: string; other: string },
        ] => {
          return [name, { one: words.one, other: words.other }];
        },
      ),
    ),
    presetTitles: sortedObject(Object.entries(PRESET_TITLES)),
    // OneUptime's ClickHouse tables by what they hold, as a finding names them (clickhouse_retention.rs).
    clickhouseTableTitles: sortedObject(
      Object.values(AnalyticsTableName).map(
        (table: string): [string, string] => {
          return [table, getClickhouseTableTitle(table)];
        },
      ),
    ),
    // The datastore versions OneUptime runs on (datastore_versions.rs, Datastore/SupportedVersions).
    datastoreVersions: SUPPORTED_DATASTORE_VERSIONS.map(
      (support: DatastoreSupport): Record<string, unknown> => {
        return {
          datastore: support.datastore,
          precision: support.precision,
          minimum: support.minimum,
          newestTested: support.newestTested,
          recommended: support.recommended,
          endOfLife: support.endOfLife.map(
            (entry: DatastoreEndOfLife): { version: string; date: string } => {
              return { version: entry.version, date: entry.date };
            },
          ),
        };
      },
    ),
    limits: {
      // From this many months before a datastore version's end of life, it is worth moving off.
      endOfLifeWarningMonths: END_OF_LIFE_WARNING_MONTHS,
      queueBacklog: QUEUE_BACKLOG_LIMIT,
      clickhouseDiskWarnFreePercent: CLICKHOUSE_DISK_WARN_FREE_PERCENT,
      clickhouseDiskFixFreePercent: CLICKHOUSE_DISK_FIX_FREE_PERCENT,
      queueJobFailuresFailingCount: QUEUE_JOB_FAILURES_FAILING_COUNT,
      queueJobFailuresRecentMs: QUEUE_JOB_FAILURES_RECENT_MS,
      globalProbeLeftBehindAfterMs: GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS,
      tlsCertRepeatedFailureFixCount: TLS_CERT_REPEATED_FAILURE_FIX_COUNT,
      tlsReasonLength: TLS_REASON_LENGTH,
      servedCertificateWarningDays: SERVED_CERTIFICATE_WARNING_DAYS,
    },
  };
};

const expectedFile: () => string = (): string => {
  return `${JSON.stringify(catalogue(), null, 2)}\n`;
};

describe("the Rust server's copy of OneUptime Health's catalogue", () => {
  test("rust/crates/ou-admin/src/health_catalogue.json is the catalogue", () => {
    const expected: string = expectedFile();

    if (process.env["UPDATE_RUST_HEALTH_CATALOGUE"] === "1") {
      fs.writeFileSync(RUST_CATALOGUE_FILE, expected);
    }

    const actual: string = fs.existsSync(RUST_CATALOGUE_FILE)
      ? fs.readFileSync(RUST_CATALOGUE_FILE, "utf8")
      : "";

    // Written again with UPDATE_RUST_HEALTH_CATALOGUE=1 npx jest RustHealthCatalogue.
    expect(actual).toBe(expected);
  });

  test("names every finding's guide, as a finding of the catalogue is given one", () => {
    for (const id of Object.values(InstallationHealthFindingId)) {
      expect(InstallationHealthUtil.getGuide(id, undefined)).toBe(
        INSTALLATION_HEALTH_WORDS[id].guide,
      );
    }
  });
});
