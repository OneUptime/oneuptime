//! The PostgreSQL schema that the Node release's migrate job leaves in an
//! empty database, plus the rows it seeds there. This release applies them
//! to a new database itself, and checks that a database the Node release
//! migrated holds them.
//!
//! `Scripts/RustCodegen/GenerateDatabaseBaseline.js` writes `baseline/`
//! from a real run of the Node migrate job (`npm run generate-rust-baseline`;
//! Docs/migrations/README.md says when). The files hold:
//! - `schema.sql`: the schema, as `pg_dump --schema-only` prints it.
//! - `typeorm_migrations.tsv`: the rows of `migrations`, which names each
//!   TypeORM migration applied, in order.
//! - `data_migrations.txt`: the data migrations recorded in `DataMigrations`.
//! - `global_config.json`: the one `GlobalConfig` row, without its
//!   `instanceId` and timestamps, which differ between installations.
//!
//! A schema of a thousand tables does not fit in one transaction on a
//! Postgres with the default lock table (`max_locks_per_transaction` 64), so
//! it is applied a few dozen statements per transaction. Each transaction
//! also records how far it got in `ou_baseline_progress`, and a run that
//! stops part way (a crash, a lost connection) is taken up where it stopped
//! by the next one. The last transaction seeds the rows and drops
//! `ou_baseline_progress`: from then on the database is the one the Node
//! release would have made.

use crate::bridge_18x::{all_bridge_migrations, apply_one_bridge, BridgeMigration};
use crate::migration_lock_wait::LockWaits;
use crate::migration_progress::{MigrationProgress, SCHEMA_MIGRATION};
use crate::schema_migrations::{LockRetries, MigrationOptions};
use crate::sql_script::split_statements;
use crate::PgError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Connection, Executor, PgConnection, PgPool, Row};
use std::collections::BTreeSet;
use std::sync::OnceLock;

const SCHEMA_SQL: &str = include_str!("../baseline/schema.sql");
const TYPEORM_MIGRATIONS_TSV: &str = include_str!("../baseline/typeorm_migrations.tsv");
const DATA_MIGRATIONS_TXT: &str = include_str!("../baseline/data_migrations.txt");
const GLOBAL_CONFIG_JSON: &str = include_str!("../baseline/global_config.json");
const POST_18_7_0_POSTMORTEM_SQL: &str =
    include_str!("../migrations/1809352000000-AddPostmortemMentionedByUserIds.sql");
const POST_18_7_0_ENTERPRISE_LICENSE_SQL: &str =
    include_str!("../migrations/1809353779000-AddEnterpriseLicenseCustomerAccess.sql");

/// A post-18.7.0 TypeORM migration that was merged after the last published
/// Node release (`18.7.0`) and baked into the frozen baseline. `oneuptime
/// migrate` applies any of these missing from an 18.7.0 database and records
/// them in `public.migrations` before the baseline check runs (`#14395`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeTypeOrmMigration {
    /// `migrations.timestamp`.
    pub timestamp: i64,
    /// `migrations.name`.
    pub name: &'static str,
    /// Idempotent SQL equivalent of the TypeORM migration's `up()`.
    pub sql: &'static str,
    /// Runs each statement outside a transaction (`CREATE INDEX CONCURRENTLY`).
    pub non_transactional: bool,
}

/// Post-18.7.0 TypeORM migrations shipped in the frozen baseline that this
/// release applies idempotently when upgrading from OneUptime `18.7.0` (`#14395`).
pub const BRIDGE_TYPEORM_MIGRATIONS: &[BridgeTypeOrmMigration] = &[
    BridgeTypeOrmMigration {
        timestamp: 1_809_352_000_000,
        name: "AddPostmortemMentionedByUserIds1809352000000",
        sql: POST_18_7_0_POSTMORTEM_SQL,
        non_transactional: false,
    },
    BridgeTypeOrmMigration {
        timestamp: 1_809_353_779_000,
        name: "AddEnterpriseLicenseCustomerAccess1809353779000",
        sql: POST_18_7_0_ENTERPRISE_LICENSE_SQL,
        non_transactional: true,
    },
];

/// Data migrations of the Node release that `oneuptime migrate` runs itself
/// on a database that lacks them, so they are not required of one.
///
/// Includes all 254 non-worker-marker data migrations of `18.7.6`
/// (`DataMigrations/Index.ts` in exact execution order: 199 pre-`17.0.0` +
/// baseline-covered, 29 `17.x`, 25 `18.x`, and `UpdateGlobalConfigFromEnv` at
/// its original slot immediately after `AddDefaultGlobalConfig`) so any
/// existing OneUptime database from `InitialMigration1717605043663` (including
/// `12.x`) can upgrade directly to the Rust server.
pub const DATA_MIGRATIONS_RUN_BY_THIS_RELEASE: &[&str] = &[
    "MigrateDefaultUserNotificationRule",
    "AddOwnerInfoToProjects",
    "MigrateDefaultUserNotificationSetting",
    "MigrateToMeteredSubscription",
    "UpdateActiveMonitorCountToBillingProvider",
    "AddMonitoringDatesToMonitor",
    "AddEndedState",
    "AddDefaultGlobalConfig",
    "UpdateGlobalConfigFromEnv",
    "AddPostedAtToPublicNotes",
    "MoveEnableSubscribersToEnableEmailSubscribersOnStatusPage",
    "AddDowntimeMonitorStatusToStatusPage",
    "AddEndDateToMonitorStatusTimeline",
    "AddEndDateToScheduledEventsStateTimeline",
    "AddEndDateToIncidentStateTimeline",
    "AddStartDateToIncidentStateTimeline",
    "AddStartDateToMonitorStatusTimeline",
    "AddStartDateToScheduledEventsStateTimeline",
    "AddDurationColumnToSpanTable",
    "ChangeLogSeverityColumnTypeFromTextToNumber",
    "AddAttributeColumnToSpanAndLog",
    "AddSecretKeyToIncomingRequestMonitor",
    "AddTelemetryServiceColor",
    "MoveGreenlockCertsToAcmeCerts",
    "GenerateNewCertsForStatusPage",
    "AddEndDateToMonitorStatusTimelineWhereEndDateIsMissing",
    "RemoveCanFromPermissions",
    "AddUnitColumnToMetricsTable",
    "ChangeMetricColumnTypeToDecimal",
    "AddAggregationTemporalityToMetric",
    "AddPointTypeToMetric",
    "AddIsMonotonicToMetric",
    "MigrateServiceLanguageToTechStack",
    "DeleteOldTelemetryTable",
    "MoveTelemetryServiceTokenToTelemetryIngestionKey",
    "AddDefaultAlertSeverityAndStateToExistingProjects",
    "RefreshDefaultUserNotificationSetting",
    "AddServiceTypeColumnToMetricsTable",
    "AddIsSubscriptionConfirmedToSubscribers",
    "AddIncidentNumber",
    "RenameRuleTypeInUserNotificationRule",
    "AddSubscriberFooterTextToStatusPage",
    "AddAlertNumber",
    "AddScheduledMaintenanceNumber",
    "UpdateRemiderDateInScheduledEvent",
    "AddAttributesColumnToTelemetryAttribute",
    "DeleteAllTelemetryAttributes",
    "DropDescriptionAndUnitColumnFromMetrics",
    "RefreshOnCallSchedulesToAddCurrentUserOnRoster",
    "AddOnCallNotificationForUsers",
    "StartOnCallUserTimeLog",
    "LowercaseDomains",
    "AddAttributeKeysColumnToTelemetryTables",
    "AddDefaultIncidentRolesToExistingProjects",
    "AddDefaultIconsToIncidentRoles",
    "UpdateObserverRoleToAllowMultipleUsers",
    "AddColumnsToExceptionInstance",
    "AddTraceIdAndSpanIdToMetricTable",
    "AddIsRootSpanToSpanTable",
    "AddHistogramProjectionToSpanTable",
    "AddExponentialHistogramAndSummaryColumnsToMetric",
    "ChangeExplicitBoundsToFloat64",
    "AddMetricMinuteAggregateMaterializedView",
    "RebuildMetricMinuteAggregateMaterializedView",
    "AddAttributeKeysSkipIndexToTelemetryTables",
    "AddMetricMinuteAggregateByHostMaterializedView",
    "AddMetricBaselineHourlyMV",
    "AddIdAndTimestampsToMVTargetTables",
    "ExtendMetricBaselineHourlyTTL",
    "AddServiceTypeColumnToTelemetryTables",
    "AddTelemetryStorageCompression",
    "MigrateTelemetryToV3PrimaryEntityId",
    "AddTtlOnlyDropPartsToTelemetryV3",
    "AddGorillaCodecToMetricValues",
    "AddUInt64TimestampsToTelemetryV3",
    "AddUInt64ToRemainingTelemetryColumns",
    "DropUpdatedAtFromTelemetryTables",
    "AddEntityKeysToTelemetryTables",
    "AddScalarEntityKeysToTelemetryTables",
    "MaterializeEntityKeysIndexOnTelemetryTables",
    "AddZstdCodecToTelemetryIdColumns",
    "AddTelemetryV3ColumnCodecs",
    "RebuildMetricBaselineHourlyWithBFloat16Quantiles",
    "AddDedupWindowToTelemetryTables",
    "DropUnusedTelemetryTables",
    "RebuildMetricAggTablesMissingPrimaryEntityId",
    "AddAttributeKeysToExceptionInstance",
    "DropPreclusteredAnalyticsBackupTables",
    "AddMutableMetricTable",
    "AddInstanceIdToGlobalConfig",
    "ConvertAnalyticsTablesToCluster",
    "AddMetricEntityMinuteAggregateMaterializedViews",
    "CloseOrphanedMonitorStatusTimelineRows",
    "MigrateMetricAggregatesToStrictSchema",
    "AddInterfaceIndexColumnsToNetworkFlow",
    "MoveNetworkDeviceMonitorCollectionToDevices",
    "BackfillNetworkSiteTypes",
    "AddShipmentColumnsToKubernetesCostAllocation",
    "AddRightSizingColumnsToKubernetesCostAllocation",
    "AddSessionIdToTelemetryTables",
    "AddScheduledMaintenanceTemplateOwnerPermissions",
    "RepairEpisodeNotificationRuleSeverity",
    "BackfillMonitorBackedDeviceStatus",
    "AddShiftReminderNotificationSettingsForUsers",
    "BackfillNetworkDeviceRoles",
    "BackfillNetworkSiteTypeParents",
    "BackfillMonitorBackedDeviceReachability",
    "NormalizeNetworkDeviceMonitoringMethod",
    "AddSessionReplayEngagementColumns",
    "AddSessionReplayVisitorIdColumn",
    "RepairHashedStringEnvelopeSecrets",
    "MoveGoogleSecOpsConnectionsToSecurityEventConnections",
    "BackfillAuditLogRootResource",
    "RepairGoogleSecOpsDetectionSeverity",
    "NormalizeMonitoringInterval",
    "ScheduleRemindersMissedByReminderRuleLookup",
    "RepairKubernetesDashboardClusterCpuTile",
    "BackfillStatusPageSubscriberUnsubscribeColumns",
    "BackfillIncidentCustomFieldVariableKeys",
    "AcceptPendingTeamInvitationsOfProjectMembers",
    "DropTtlOnlyDropPartsFromMixedRetentionTables",
    "RoundTtlToDayOnMixedRetentionTables",
    "AddIncomingCallMissedNotificationSettingsForUsers",
    "NormalizeListOrder",
    "RewriteMeasurementPointsInTheirUnit",
    "SetFileVisibilityFromPublishedRecords",
    "SetWorkspaceSummaryTimezones",
    "AddTelemetryServiceMetricsPermissions",
    "HideImagesOfPrivateIncidents",
    "HideImagesOfHiddenRecordNotes",
    "AddAuditLogWorkflowColumns",
    "BackfillSecurityCaseNextStepCheckAt",
    "AddSecurityCaseStepRegressedNotificationSettingsForUsers",
    "RemoveNotificationSettingsOfFormerMembers",
    "NotifyOwnersOfStoppedApiKeysAndScim",
    "HideImagesOfScheduledAnnouncements",
    "RemoveProjectAccessOfFormerMembers",
    "AddMissingIdsToMonitorSteps",
    "EncryptProjectCallSMSConfigTwilioAuthToken",
    "MaterializeAttributeValuesIndex",
    "RemoveChatAccountLinksNotMadeBySignIn",
    "RemoveNotificationSettingsOfNonMembers",
    "RecordContainerPercentMetricUnits",
    "MoveHuntressConnectionsToWorkflows",
    "DropLegacyHuntressTables",
    "BackfillFirstPagedAt",
    "AddSecurityCaseNotificationSettingsForUsers",
    "AddSecurityCaseTargetAndTaskNotificationSettingsForUsers",
    "AddProcessColumnsToSecurityEvent",
    "AddTagsColumnToCloudCost",
    "AddAmortizedAndNetCostColumnsToCloudCost",
    "AddDefaultPostmortemStatusesToExistingProjects",
    "BackfillLabelNameSortKeys",
    "FillSyntheticMonitorBrowsersAndScreenSizes",
    "AddIncidentSlaBreachedNotificationSettingsForUsers",
    "RewriteFeedAttachmentLinks",
    "AddRequestColumnsToSecurityEvent",
    "AddIsEntrySpanToSpanTable",
    "AddSecurityHuntNotificationSettingsForUsers",
    "AddUserIdToExceptionInstance",
    "BindInfrastructureMonitorSteps",
    "AddNetworkTrafficUsageUplinkHealthColumns",
    "RecordApproversAskedAboutWaitingPublicNotes",
    "RestoreNamespaceMetricMonitorTotals",
    "AddSessionReplayCustomSignalColumns",
    "RedactLatestIncomingRequests",
    "ClearMonitorGroupOnMonitorStatusPageResources",
    "BackfillProjectMilestones",
    "RecordMonitoringOffOnStatusTimelines",
    "SettleOnCallNotificationsStuckBeforeUpgrade",
    "RestampDevicesOfMonitorsNotChecked",
    "EncryptGlobalConfigCredentials",
    "HashMasterApiKey",
    "HashProjectApiKeys",
    "BackfillNetworkEndpointCoarseLastSeenAt",
    "MoveRunbookApprovalsBeforeTheirSteps",
    "MoveRunbookSecretsAndCredentialsToVariables",
    "RemoveRunbookCredentials",
    "RedactPersonalDataInProductAnalyticsPages",
    "ReadHashRoutesInProductAnalyticsEntryPages",
    "ScrubProductAnalyticsAddresses",
    "ScrubSessionReplayAddresses",
    "ResolveWhatMonitorsTurnedOffWouldHaveResolved",
    "EncryptUploadedCertificateKeys",
    "EncryptLetsEncryptKeys",
    "BackfillMonitorFirstMeasuredAt",
    "BackfillMonitorFirstMeasuredAtForUptimeHistory",
    "EncryptProjectCredentials",
    "SwitchOffRulesLimitedOnlyToDeletedRecords",
    "EncryptWebhookAddresses",
    "EncryptSnmpCredentials",
    "MoveLegacySnmpV3AuthToColumns",
    "MaskWebhookAddressesInLogs",
    "HashPresentedKeysForLookup",
    "RestoreCutMicrosoftTeamsChatIds",
    "BackfillNetworkDeviceManufacturer",
    "NoteTestPagesAcknowledgedBeforeFirstSteps",
    "BackfillTelemetryMilestonesFromClickhouse",
    "BackfillDataObservabilityAttentionColumns",
    "ReadWebAppVersionsInProductAnalyticsSessions",
    "KeepProductAnalyticsForTheLongestRetention",
    "BackfillProductAnalyticsFromKeptSessions",
    "LinkMonitorsToTheirNetworkDevices",
    "AddAuditLogWorkflowRunAsColumns",
    "MoveMonitorsOffRetiredCloudMetrics",
    "MoveChartsAndSlosOffRetiredCloudMetrics",
    "RequireTokenToAcknowledgeOnCallPages",
    "KeepManagedDeviceCheckInMonitorsOnAndroid",
    "CopyAuditLogWorkflowRunAsGiverColumns",
    "RedactDataSecurityIssueExplanationLogs",
    "MaterializeSecurityEventCreatedAtIndex",
    "UpgradeLibraryRuleCopies",
    "WithholdAuditRecordNamesInSecurityEvents",
    "AddSecurityCaseAiHandOffNotificationSettingsForUsers",
    "RestoreContainerAppRequestMonitorTotals",
    "UpgradeLibraryRuleCopiesForHashedAddresses",
    "AddSensitiveFileRuleToScannersPolicies",
    "DeleteStatusPageResourcesThatShowNothing",
    "MetricScrubRulesMatchTheirPatternType",
    "EndOnCallTimeLogsOfDeletedPolicies",
    "WorkOutMonitorsPausedByIncidents",
    "AddSensitiveFileServedToRecommendedRules",
    "MergeBackExceptionsSplitByFailedLookups",
    "MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType",
    "LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime",
    "RecordWhatPausedMonitorsOnStatusTimelines",
    "RepairScheduleLayerRestrictionTypes",
    "MoveWeeklyWindowsOntoTheirDays",
    "ArchiveHostsRegisteredFromNonHostTelemetry",
    "ScopeTemplateDashboardVariablesToTheirResources",
    "GroupHostsDashboardChartsByHost",
    "ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType",
    "RecordPoliciesMonitorsWereLetGoFrom",
    "MoveWorkingAndActiveHoursOntoTheirDays",
    "AddMonitorStepIdToMetricTable",
    "LeaveStaleMarkersOutOfMetricRollups",
    "ClearServiceOnProviderLlmCostBudgets",
    "SwitchNextOnCallTo24HourShiftReminder",
    "UnpinDayPartitionsFromLongestRetention",
    "UnpinMonthPartitionsFromLongestRetention",
    "DropReplacedHistogramProjections",
    "RoundTtlToDayOnNetworkTrafficTables",
    "MaterializeSecurityScanArrivalIndexes",
    "DefaultAttributeKeysToMapKeys",
    "AddIconsToNetworkDeviceRoles",
    "TightenRumSessionIdBloomFilter",
    "DropTraceByIdAndExceptionGroupProjections",
    "LetLightweightDeletesRebuildProjections",
    "SetMeasuredCodecsOnTelemetryColumns",
    "BackfillInventoryCoarseLastSeenAt",
    "MaterializeAttributeMapKeysIndex",
    "AddCustomCertificateExpiresAt",
    "BackfillIncidentCallTranscriptSignInAccount",
    "AddAuditLogMcpClientColumns",
];

/// Records how far an interrupted application got; dropped once it is done.
pub const PROGRESS_TABLE: &str = "ou_baseline_progress";

/// Statements applied per transaction: few enough locks for a Postgres with
/// the default lock table, shared by many sessions.
pub const DEFAULT_CHUNK_STATEMENTS: usize = 64;

/// Settings `pg_dump` starts its scripts with, for one transaction.
const TRANSACTION_SETTINGS: &str = "SET LOCAL statement_timeout = 0; \
     SET LOCAL lock_timeout = 0; \
     SET LOCAL idle_in_transaction_session_timeout = 0; \
     SET LOCAL standard_conforming_strings = on; \
     SELECT pg_catalog.set_config('search_path', '', true); \
     SET LOCAL check_function_bodies = false; \
     SET LOCAL xmloption = content; \
     SET LOCAL client_min_messages = warning; \
     SET LOCAL row_security = off; \
     SET LOCAL default_tablespace = ''; \
     SET LOCAL default_table_access_method = heap";

/// A row of `migrations`: one TypeORM migration the Node release applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeOrmMigration {
    /// `migrations.timestamp`.
    pub timestamp: i64,
    /// `migrations.name`.
    pub name: String,
}

/// The Node release's schema and seeded rows, read from `baseline/`.
#[derive(Debug, Clone)]
pub struct Baseline {
    statements: Vec<String>,
    typeorm_migrations: Vec<TypeOrmMigration>,
    data_migrations: Vec<String>,
    global_config: serde_json::Value,
    fingerprint: String,
}

impl Baseline {
    /// The baseline built into this release.
    pub fn embedded() -> Result<&'static Baseline, PgError> {
        static EMBEDDED: OnceLock<Result<Baseline, String>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| {
                Baseline::read(
                    SCHEMA_SQL,
                    TYPEORM_MIGRATIONS_TSV,
                    DATA_MIGRATIONS_TXT,
                    GLOBAL_CONFIG_JSON,
                )
            })
            .as_ref()
            .map_err(String::clone)
            .map_err(PgError::InvalidBaseline)
    }

    /// Reads a baseline from the contents of its four files.
    pub fn parse(
        schema_sql: &str,
        typeorm_migrations_tsv: &str,
        data_migrations_txt: &str,
        global_config_json: &str,
    ) -> Result<Self, PgError> {
        Self::read(
            schema_sql,
            typeorm_migrations_tsv,
            data_migrations_txt,
            global_config_json,
        )
        .map_err(PgError::InvalidBaseline)
    }

    /// `parse`, saying what is wrong with a broken baseline.
    fn read(
        schema_sql: &str,
        typeorm_migrations_tsv: &str,
        data_migrations_txt: &str,
        global_config_json: &str,
    ) -> Result<Self, String> {
        let invalid = |reason: String| reason;

        let statements = split_statements(schema_sql);
        if statements.is_empty() {
            return Err(invalid("schema.sql has no statements".to_string()));
        }
        if let Some(meta) = statements.iter().find(|s| s.starts_with('\\')) {
            return Err(invalid(format!(
                "schema.sql holds a psql command, which only psql runs: {}",
                preview(meta)
            )));
        }

        let mut typeorm_migrations = Vec::new();
        let mut typeorm_names = BTreeSet::new();
        for (number, line) in typeorm_migrations_tsv.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let row = line
                .split_once('\t')
                .and_then(|(timestamp, name)| {
                    Some(TypeOrmMigration {
                        timestamp: timestamp.trim().parse().ok()?,
                        name: Some(name.trim()).filter(|n| !n.is_empty())?.to_string(),
                    })
                })
                .ok_or_else(|| {
                    invalid(format!(
                        "typeorm_migrations.tsv line {} is not `timestamp<TAB>name`",
                        number + 1
                    ))
                })?;
            if !typeorm_names.insert(row.name.clone()) {
                return Err(invalid(format!(
                    "typeorm_migrations.tsv names {} twice",
                    row.name
                )));
            }
            typeorm_migrations.push(row);
        }
        if typeorm_migrations.is_empty() {
            return Err(invalid(
                "typeorm_migrations.tsv names no migration".to_string(),
            ));
        }

        let mut data_migrations = Vec::new();
        let mut data_names = BTreeSet::new();
        for name in data_migrations_txt.lines().map(str::trim) {
            if name.is_empty() {
                continue;
            }
            if !data_names.insert(name) {
                return Err(invalid(format!("data_migrations.txt names {name} twice")));
            }
            data_migrations.push(name.to_string());
        }

        let global_config: serde_json::Value = serde_json::from_str(global_config_json)
            .map_err(|err| invalid(format!("global_config.json: {err}")))?;
        if global_config
            .get("_id")
            .and_then(|id| id.as_str())
            .is_none()
        {
            return Err(invalid(
                "global_config.json is not a GlobalConfig row with an _id".to_string(),
            ));
        }

        let mut hasher = Sha256::new();
        for part in [
            schema_sql,
            typeorm_migrations_tsv,
            data_migrations_txt,
            global_config_json,
        ] {
            hasher.update(part.len().to_le_bytes());
            hasher.update(part.as_bytes());
        }

        Ok(Self {
            statements,
            typeorm_migrations,
            data_migrations,
            global_config,
            fingerprint: hex::encode(hasher.finalize()),
        })
    }

    /// The schema's statements, in the order they are applied.
    pub fn statements(&self) -> &[String] {
        &self.statements
    }

    /// The rows of `migrations`, in order.
    pub fn typeorm_migrations(&self) -> &[TypeOrmMigration] {
        &self.typeorm_migrations
    }

    /// The data migrations recorded as executed.
    pub fn data_migrations(&self) -> &[String] {
        &self.data_migrations
    }

    /// The `GlobalConfig` row, without `instanceId`, `createdAt` and `updatedAt`.
    pub fn global_config(&self) -> &serde_json::Value {
        &self.global_config
    }

    /// This baseline with `values` (column to value) written over its
    /// `GlobalConfig` row: what the data migrations it records as done wrote
    /// from this server's configuration, which the baseline's row, made with
    /// none, does not hold. The fingerprint stays the baseline's, so a run
    /// that stopped part way is taken up whatever the configuration.
    pub fn with_global_config_values(
        &self,
        values: &serde_json::Map<String, serde_json::Value>,
    ) -> Baseline {
        let mut baseline = self.clone();
        if let Some(row) = baseline.global_config.as_object_mut() {
            for (column, value) in values {
                row.insert(column.clone(), value.clone());
            }
        }
        baseline
    }

    /// This baseline without the record of the data migration `name`, one
    /// of [`DATA_MIGRATIONS_RUN_BY_THIS_RELEASE`], which the migrate job's
    /// data migration step then runs, as the Node release runs it on a new
    /// database. The fingerprint stays the baseline's.
    pub fn without_data_migration(&self, name: &str) -> Baseline {
        let mut baseline = self.clone();
        baseline.data_migrations.retain(|recorded| recorded != name);
        baseline
    }

    /// This baseline with the data migrations `names` recorded too: what a
    /// release runs once on an older database, and a new one has no need of.
    /// The fingerprint stays the baseline's.
    pub fn with_data_migrations(&self, names: &[&str]) -> Baseline {
        let mut baseline = self.clone();
        baseline
            .data_migrations
            .extend(names.iter().map(|name| (*name).to_string()));
        baseline
    }

    /// SHA-256 of the four files: which baseline an interrupted run applied.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// What a database holds, as far as the baseline is concerned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum DatabaseState {
    /// Nothing of OneUptime's but, perhaps, this release's own `ou_` tables.
    Empty,
    /// A run stopped part way through applying the baseline.
    Interrupted {
        /// Statements it applied: the next run starts at this one.
        next_statement: usize,
        /// The fingerprints of the baselines it applied (one, unless broken).
        fingerprints: Vec<String>,
    },
    /// The Node release, or an earlier run, migrated it.
    Migrated {
        /// Names in `migrations`.
        typeorm_migrations: BTreeSet<String>,
        /// Names in `DataMigrations` that are executed.
        data_migrations: BTreeSet<String>,
    },
    /// Tables of something else, and no `migrations` table.
    Foreign {
        /// A few of those tables.
        relations: Vec<String>,
    },
}

/// What a run does with the baseline, once it has looked at the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum BaselineStep {
    /// Applies it from statement `from_statement` (0 on an empty database).
    Apply {
        /// The first statement to apply.
        from_statement: usize,
        /// How many statements the baseline has.
        statements: usize,
    },
    /// The database holds it already.
    AlreadyApplied {
        /// TypeORM migrations the database has and this release does not
        /// know: a newer release migrated it.
        newer_typeorm_migrations: Vec<String>,
    },
}

/// Looks at the database `conn` is connected to.
pub async fn inspect_database(conn: &mut PgConnection) -> Result<DatabaseState, PgError> {
    let tables = sqlx::query(
        "SELECT to_regclass('public.migrations') IS NOT NULL AS migrations, \
                to_regclass('public.\"DataMigrations\"') IS NOT NULL AS data_migrations, \
                to_regclass('public.ou_baseline_progress') IS NOT NULL AS progress",
    )
    .fetch_one(&mut *conn)
    .await?;
    let has_migrations: bool = tables.try_get("migrations")?;
    let has_data_migrations: bool = tables.try_get("data_migrations")?;
    let has_progress: bool = tables.try_get("progress")?;

    if has_progress {
        let row = sqlx::query(
            "SELECT COALESCE(max(next_statement), 0)::bigint AS next_statement, \
                    COALESCE(array_agg(DISTINCT fingerprint) FILTER (WHERE fingerprint IS NOT NULL), '{}') AS fingerprints \
               FROM public.ou_baseline_progress",
        )
        .fetch_one(&mut *conn)
        .await?;
        let next_statement: i64 = row.try_get("next_statement")?;
        return Ok(DatabaseState::Interrupted {
            next_statement: usize::try_from(next_statement).unwrap_or(usize::MAX),
            fingerprints: row.try_get("fingerprints")?,
        });
    }

    if has_migrations {
        let typeorm_migrations: Vec<String> =
            sqlx::query_scalar("SELECT name::text FROM public.migrations")
                .fetch_all(&mut *conn)
                .await?;
        // A database from before data migrations were recorded has none.
        let data_migrations: Vec<String> = if has_data_migrations {
            sqlx::query_scalar("SELECT name::text FROM public.\"DataMigrations\" WHERE executed")
                .fetch_all(&mut *conn)
                .await?
        } else {
            Vec::new()
        };
        return Ok(DatabaseState::Migrated {
            typeorm_migrations: typeorm_migrations.into_iter().collect(),
            data_migrations: data_migrations.into_iter().collect(),
        });
    }

    let relations: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_catalog.pg_class c \
           JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
          WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p', 'v', 'm', 'S', 'f') \
            AND c.relname NOT LIKE 'ou\\_%' \
          ORDER BY c.relname LIMIT 5",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(if relations.is_empty() {
        DatabaseState::Empty
    } else {
        DatabaseState::Foreign { relations }
    })
}

/// Returns the historical TypeORM bridge migrations still missing from a
/// migrated database in `state` when **every** missing baseline TypeORM
/// migration is covered by the bridge (every post-initial TypeORM migration
/// through `18.7.6` plus the post-`18.7.0` migrations).
///
/// Returns an empty vector when the database is empty/interrupted/foreign,
/// already holds the full baseline, or is missing `InitialMigration1717605043663`
/// (which is only created on an empty database).
pub fn pending_bridge_migrations(
    state: &DatabaseState,
    baseline: &Baseline,
) -> Vec<&'static BridgeMigration> {
    let DatabaseState::Migrated {
        typeorm_migrations, ..
    } = state
    else {
        return Vec::new();
    };
    let Ok(all_bridges) = all_bridge_migrations() else {
        return Vec::new();
    };
    let mut pending = Vec::new();
    for migration in baseline.typeorm_migrations() {
        if typeorm_migrations.contains(&migration.name) {
            continue;
        }
        let Some(bridge) = all_bridges
            .iter()
            .find(|candidate| candidate.name == migration.name)
        else {
            return Vec::new();
        };
        pending.push(bridge);
    }
    pending
}

/// Like [`decide`], but accounts for all bridged `18.x` + post-`18.7.0`
/// TypeORM migrations that `oneuptime migrate` applies directly before
/// reaching the frozen baseline.
pub fn decide_with_bridge(
    state: &DatabaseState,
    baseline: &Baseline,
) -> Result<(BaselineStep, Vec<&'static BridgeMigration>), PgError> {
    let pending = pending_bridge_migrations(state, baseline);
    if pending.is_empty() {
        return decide(state, baseline).map(|step| (step, Vec::new()));
    }
    let DatabaseState::Migrated {
        typeorm_migrations,
        data_migrations,
    } = state
    else {
        return decide(state, baseline).map(|step| (step, Vec::new()));
    };
    let mut bridged_typeorm = typeorm_migrations.clone();
    for bridge in &pending {
        bridged_typeorm.insert(bridge.name.clone());
    }
    let bridged_state = DatabaseState::Migrated {
        typeorm_migrations: bridged_typeorm,
        data_migrations: data_migrations.clone(),
    };
    let step = decide(&bridged_state, baseline)?;
    Ok((step, pending))
}

/// Applies any missing `18.x` + post-`18.7.0` bridge migrations on an existing
/// `18.0.0`..`18.7.6` database and records each applied migration in
/// `public.migrations` so the database reaches the frozen baseline before
/// [`decide`] runs.
///
/// They run on `conn`; `pool` is where its session is looked at meanwhile, for
/// what each says while it runs. Returns the names of the bridge migrations
/// that ran, in order.
pub async fn apply_bridge_migrations(
    conn: &mut PgConnection,
    pool: &PgPool,
    baseline: &Baseline,
    options: MigrationOptions,
) -> Result<Vec<String>, PgError> {
    let policy = options.statement_lock;
    let state = inspect_database(conn).await?;
    let pending = pending_bridge_migrations(&state, baseline);
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let mut applied = Vec::new();
    let total = pending.len();
    for (index, bridge) in pending.into_iter().enumerate() {
        // Said as the Node release said each TypeORM migration it applied.
        let waits = LockWaits::of_session(conn, pool, policy.lock_timeout).await;
        let progress = MigrationProgress::start(
            SCHEMA_MIGRATION,
            &bridge.name,
            index + 1,
            total,
            &waits,
            options.heartbeat,
        );
        let mut retries = LockRetries::new(policy);
        loop {
            match apply_one_bridge(conn, bridge, policy.lock_timeout).await {
                Ok(()) => break,
                Err(failed) => retries.after_failure(&bridge.name, failed, &waits).await?,
            }
        }
        progress.finished();
        applied.push(bridge.name.clone());
    }
    Ok(applied)
}

/// Decides what to do with `baseline` in a database in `state`, or why
/// nothing can be done.
pub fn decide(state: &DatabaseState, baseline: &Baseline) -> Result<BaselineStep, PgError> {
    match state {
        DatabaseState::Empty => Ok(BaselineStep::Apply {
            from_statement: 0,
            statements: baseline.statements.len(),
        }),
        DatabaseState::Interrupted {
            next_statement,
            fingerprints,
        } => {
            let same = fingerprints.iter().all(|f| f == baseline.fingerprint());
            if !same || *next_statement > baseline.statements.len() {
                return Err(PgError::BaselineChanged {
                    found: fingerprints.join(", "),
                    expected: baseline.fingerprint().to_string(),
                });
            }
            Ok(BaselineStep::Apply {
                from_statement: *next_statement,
                statements: baseline.statements.len(),
            })
        }
        DatabaseState::Foreign { relations } => Err(PgError::NotOneUptimeDatabase {
            relations: relations.clone(),
        }),
        DatabaseState::Migrated {
            typeorm_migrations,
            data_migrations,
        } => {
            let known: BTreeSet<&str> = baseline
                .typeorm_migrations
                .iter()
                .map(|m| m.name.as_str())
                .collect();
            let missing: Vec<&TypeOrmMigration> = baseline
                .typeorm_migrations
                .iter()
                .filter(|m| !typeorm_migrations.contains(&m.name))
                .collect();
            if let Some(first) = missing.first() {
                return Err(PgError::BehindBaseline {
                    missing: missing.len(),
                    first_missing: first.name.clone(),
                });
            }
            let missing_data: Vec<String> = baseline
                .data_migrations
                .iter()
                .filter(|name| !data_migrations.contains(*name))
                // Names containing `:` (such as `MergeBackExceptionsSplitByFailedLookups:Swept`)
                // are written by deferred background worker jobs rather than the migrate job,
                // so a freshly migrated 18.7.0 database may legitimately lack them (#14395).
                .filter(|name| !name.contains(':'))
                .filter(|name| !DATA_MIGRATIONS_RUN_BY_THIS_RELEASE.contains(&name.as_str()))
                .cloned()
                .collect();
            if !missing_data.is_empty() {
                return Err(PgError::DataMigrationsBehind {
                    missing: missing_data,
                });
            }
            Ok(BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: typeorm_migrations
                    .iter()
                    .filter(|name| !known.contains(name.as_str()))
                    .cloned()
                    .collect(),
            })
        }
    }
}

/// Applies `baseline` from statement `from`, `chunk_statements` statements
/// per transaction, then seeds its rows.
pub async fn apply_baseline(
    conn: &mut PgConnection,
    baseline: &Baseline,
    from: usize,
    chunk_statements: usize,
) -> Result<(), PgError> {
    (&mut *conn)
        .execute(
            "CREATE TABLE IF NOT EXISTS public.ou_baseline_progress (\
            next_statement integer PRIMARY KEY, \
            fingerprint text NOT NULL, \
            \"appliedAt\" timestamp with time zone NOT NULL DEFAULT now())",
        )
        .await?;

    let mut next = from;
    let rest = baseline.statements.get(from..).unwrap_or_default();
    for chunk in rest.chunks(chunk_statements.max(1)) {
        let mut tx = conn.begin().await?;
        (&mut *tx).execute(TRANSACTION_SETTINGS).await?;
        for (offset, statement) in chunk.iter().enumerate() {
            // Bundled schema baseline statements ship inside the binary.
            (&mut *tx)
                .execute(sqlx::AssertSqlSafe(statement.as_str()))
                .await
                .map_err(|err| PgError::BaselineStatement {
                    index: next + offset,
                    statement: preview(statement).to_string(),
                    reason: err.to_string(),
                })?;
        }
        next += chunk.len();
        sqlx::query(
            "INSERT INTO public.ou_baseline_progress (next_statement, fingerprint) VALUES ($1, $2)",
        )
        .bind(i32::try_from(next).unwrap_or(i32::MAX))
        .bind(baseline.fingerprint())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::debug!(
            next_statement = next,
            of = baseline.statements.len(),
            "baseline chunk applied"
        );
    }

    seed(conn, baseline).await
}

/// Seeds the rows the Node release's migrate job leaves in a new database,
/// and drops the progress table, in one transaction.
async fn seed(conn: &mut PgConnection, baseline: &Baseline) -> Result<(), PgError> {
    let mut tx = conn.begin().await?;
    (&mut *tx).execute(TRANSACTION_SETTINGS).await?;

    let timestamps: Vec<i64> = baseline
        .typeorm_migrations
        .iter()
        .map(|m| m.timestamp)
        .collect();
    let names: Vec<&str> = baseline
        .typeorm_migrations
        .iter()
        .map(|m| m.name.as_str())
        .collect();
    // TypeORM inserts one row per migration, so ids count up from 1 in order.
    sqlx::query(
        "INSERT INTO public.migrations (id, \"timestamp\", name) \
         SELECT m.ord, m.ts, m.name FROM unnest($1::bigint[], $2::varchar[]) WITH ORDINALITY AS m(ts, name, ord)",
    )
    .bind(&timestamps)
    .bind(&names)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "SELECT pg_catalog.setval(pg_catalog.pg_get_serial_sequence('public.migrations', 'id'), \
                (SELECT max(id) FROM public.migrations), true)",
    )
    .execute(&mut *tx)
    .await?;

    // Executed in order, as the Node release executes them.
    sqlx::query(
        "INSERT INTO public.\"DataMigrations\" (version, name, executed, \"executedAt\", \"createdByActorType\") \
         SELECT 1, d.name, true, pg_catalog.clock_timestamp(), 'System' \
           FROM unnest($1::varchar[]) WITH ORDINALITY AS d(name, ord) ORDER BY d.ord",
    )
    .bind(baseline.data_migrations())
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO public.\"GlobalConfig\" \
         SELECT * FROM pg_catalog.jsonb_populate_record(NULL::public.\"GlobalConfig\", \
            $1::jsonb || pg_catalog.jsonb_build_object('instanceId', public.uuid_generate_v4(), \
                                                       'createdAt', pg_catalog.now(), \
                                                       'updatedAt', pg_catalog.now()))",
    )
    .bind(baseline.global_config())
    .execute(&mut *tx)
    .await?;

    (&mut *tx)
        .execute("DROP TABLE public.ou_baseline_progress")
        .await?;
    tx.commit().await?;
    Ok(())
}

/// The start of a statement, for messages.
pub(crate) fn preview(statement: &str) -> &str {
    let limit = 200.min(statement.len());
    let mut end = limit;
    while !statement.is_char_boundary(end) {
        end -= 1;
    }
    &statement[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = "CREATE TABLE public.migrations (id integer NOT NULL, \"timestamp\" bigint NOT NULL, name character varying NOT NULL);";
    const TSV: &str = "1\tFirst1\n2\tSecond2\n";
    const DATA: &str = "SeedOne\nUpdateGlobalConfigFromEnv\n";
    const CONFIG: &str = r#"{"_id": "00000000-0000-0000-0000-000000000000"}"#;

    fn baseline() -> Result<Baseline, PgError> {
        Baseline::parse(SCHEMA, TSV, DATA, CONFIG)
    }

    fn reason(result: Result<Baseline, PgError>) -> String {
        result.err().map(|err| err.to_string()).unwrap_or_default()
    }

    #[test]
    fn the_embedded_baseline_is_the_node_releases() -> Result<(), Box<dyn std::error::Error>> {
        let embedded = Baseline::embedded()?;
        // The same parse, cached.
        assert!(std::ptr::eq(embedded, Baseline::embedded()?));
        assert!(embedded.statements().len() > 9_000);
        assert!(embedded
            .statements()
            .iter()
            .any(|s| s.starts_with("CREATE TABLE public.\"GlobalConfig\"")));
        let first = embedded
            .typeorm_migrations()
            .first()
            .ok_or("no migrations")?;
        assert_eq!(first.name, "InitialMigration1717605043663");
        assert!(embedded
            .typeorm_migrations()
            .windows(2)
            .all(|pair| pair[0].timestamp <= pair[1].timestamp));
        assert!(embedded
            .data_migrations()
            .iter()
            .any(|name| name == "AddDefaultGlobalConfig"));
        assert_eq!(
            embedded.global_config()["_id"],
            "00000000-0000-0000-0000-000000000000"
        );
        assert!(embedded.global_config().get("instanceId").is_none());
        assert_eq!(embedded.fingerprint().len(), 64);
        Ok(())
    }

    /// Every table the schema describes is one `oneuptime migrate` makes - the baseline's, or one
    /// a migration adds - so whatever names a table by its descriptor names one PostgreSQL holds
    /// (#14704).
    #[test]
    fn the_schema_s_tables_are_those_the_migrations_make() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut scripts = vec![SCHEMA_SQL.to_string()];
        let migrations = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        for file in std::fs::read_dir(migrations)? {
            scripts.push(std::fs::read_to_string(file?.path())?);
        }
        let mut made = BTreeSet::new();
        for created in scripts
            .iter()
            .flat_map(|sql| sql.split("CREATE TABLE ").skip(1))
        {
            let name = created.strip_prefix("IF NOT EXISTS ").unwrap_or(created);
            let name = name.strip_prefix("public.").unwrap_or(name);
            let name = match name.strip_prefix('"') {
                Some(quoted) => quoted.split('"').next(),
                None => name.split([' ', '(']).next(),
            };
            made.extend(name);
        }
        let missing: Vec<&str> = ou_schema_ir::pg_tables()
            .iter()
            .map(|table| table.table_name)
            .filter(|table| !made.contains(table))
            .collect();
        assert_eq!(missing, Vec::<&str>::new());
        Ok(())
    }

    #[test]
    fn a_baseline_reads_its_four_files() -> Result<(), PgError> {
        let parsed = Baseline::parse(
            SCHEMA,
            "\n1\tFirst1\n\n2\t Second2 \n",
            " SeedOne \n\n",
            CONFIG,
        )?;
        assert_eq!(parsed.statements().len(), 1);
        assert_eq!(
            parsed.typeorm_migrations(),
            &[
                TypeOrmMigration {
                    timestamp: 1,
                    name: "First1".to_string()
                },
                TypeOrmMigration {
                    timestamp: 2,
                    name: "Second2".to_string()
                }
            ]
        );
        assert_eq!(parsed.data_migrations(), &["SeedOne".to_string()]);
        // Every file counts towards the fingerprint.
        let other = Baseline::parse(SCHEMA, TSV, "SeedTwo\n", CONFIG)?;
        assert_ne!(baseline()?.fingerprint(), other.fingerprint());
        assert_eq!(baseline()?.fingerprint(), baseline()?.fingerprint());
        Ok(())
    }

    #[test]
    fn broken_baselines_are_refused() {
        assert!(reason(Baseline::parse("-- nothing", TSV, DATA, CONFIG)).contains("no statements"));
        assert!(
            reason(Baseline::parse("\\restrict abc", TSV, DATA, CONFIG)).contains("psql command")
        );
        assert!(reason(Baseline::parse(SCHEMA, "x\tFirst\n", DATA, CONFIG)).contains("line 1"));
        assert!(reason(Baseline::parse(SCHEMA, "1 First\n", DATA, CONFIG)).contains("line 1"));
        assert!(reason(Baseline::parse(SCHEMA, "1\t \n", DATA, CONFIG)).contains("line 1"));
        assert!(reason(Baseline::parse(SCHEMA, "1\tA\n2\tA\n", DATA, CONFIG)).contains("A twice"));
        assert!(reason(Baseline::parse(SCHEMA, "\n", DATA, CONFIG)).contains("no migration"));
        assert!(reason(Baseline::parse(SCHEMA, TSV, "A\nA\n", CONFIG)).contains("A twice"));
        assert!(reason(Baseline::parse(SCHEMA, TSV, DATA, "{")).contains("global_config.json"));
        assert!(reason(Baseline::parse(SCHEMA, TSV, DATA, "{}")).contains("_id"));
    }

    #[test]
    fn an_empty_database_gets_the_whole_baseline() -> Result<(), PgError> {
        let b = baseline()?;
        assert_eq!(
            decide(&DatabaseState::Empty, &b)?,
            BaselineStep::Apply {
                from_statement: 0,
                statements: 1
            }
        );
        Ok(())
    }

    #[test]
    fn an_interrupted_run_is_taken_up_only_with_its_own_baseline() -> Result<(), PgError> {
        let b = baseline()?;
        let resumed = DatabaseState::Interrupted {
            next_statement: 1,
            fingerprints: vec![b.fingerprint().to_string()],
        };
        assert_eq!(
            decide(&resumed, &b)?,
            BaselineStep::Apply {
                from_statement: 1,
                statements: 1
            }
        );
        let fresh = DatabaseState::Interrupted {
            next_statement: 0,
            fingerprints: Vec::new(),
        };
        assert!(matches!(
            decide(&fresh, &b)?,
            BaselineStep::Apply {
                from_statement: 0,
                ..
            }
        ));

        let other = DatabaseState::Interrupted {
            next_statement: 1,
            fingerprints: vec!["another".to_string()],
        };
        assert!(matches!(
            decide(&other, &b),
            Err(PgError::BaselineChanged { found, .. }) if found == "another"
        ));
        let past_the_end = DatabaseState::Interrupted {
            next_statement: 2,
            fingerprints: vec![b.fingerprint().to_string()],
        };
        assert!(matches!(
            decide(&past_the_end, &b),
            Err(PgError::BaselineChanged { .. })
        ));
        Ok(())
    }

    #[test]
    fn a_foreign_database_is_left_alone() -> Result<(), PgError> {
        let state = DatabaseState::Foreign {
            relations: vec!["orders".to_string()],
        };
        assert!(matches!(
            decide(&state, &baseline()?),
            Err(PgError::NotOneUptimeDatabase { relations }) if relations == ["orders"]
        ));
        Ok(())
    }

    fn migrated(typeorm: &[&str], data: &[&str]) -> DatabaseState {
        DatabaseState::Migrated {
            typeorm_migrations: typeorm.iter().map(|s| s.to_string()).collect(),
            data_migrations: data.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn a_migrated_database_must_hold_the_whole_baseline() -> Result<(), PgError> {
        let b = baseline()?;
        // Up to date; the env-reading data migration, which migrate runs
        // itself, is not required.
        assert_eq!(
            decide(&migrated(&["First1", "Second2"], &["SeedOne"]), &b)?,
            BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: Vec::new()
            }
        );
        // A newer release migrated it.
        assert_eq!(
            decide(
                &migrated(
                    &["First1", "Second2", "Third3"],
                    &["SeedOne", "UpdateGlobalConfigFromEnv"]
                ),
                &b
            )?,
            BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: vec!["Third3".to_string()]
            }
        );
        // An older release migrated it.
        assert!(matches!(
            decide(&migrated(&["First1"], &["SeedOne"]), &b),
            Err(PgError::BehindBaseline { missing: 1, first_missing }) if first_missing == "Second2"
        ));
        // Its data migrations did not all run.
        assert!(matches!(
            decide(&migrated(&["First1", "Second2"], &[]), &b),
            Err(PgError::DataMigrationsBehind { missing }) if missing == ["SeedOne"]
        ));
        Ok(())
    }

    #[test]
    fn the_configurations_values_are_written_over_the_seeded_row() -> Result<(), PgError> {
        let b = baseline()?;
        let mut values = serde_json::Map::new();
        values.insert(
            "smtpHost".to_string(),
            serde_json::json!("mail.example.com"),
        );
        values.insert(
            "_id".to_string(),
            serde_json::json!(b.global_config()["_id"]),
        );
        let seeded = b.with_global_config_values(&values);
        assert_eq!(seeded.global_config()["smtpHost"], "mail.example.com");
        assert_eq!(seeded.fingerprint(), b.fingerprint());
        assert_eq!(seeded.data_migrations(), b.data_migrations());
        // Or left for the data migration step to run.
        let pending = b.without_data_migration("SeedOne");
        assert!(!pending.data_migrations().contains(&"SeedOne".to_string()));
        assert_eq!(
            pending.data_migrations().len(),
            b.data_migrations().len() - 1
        );
        assert_eq!(pending.fingerprint(), b.fingerprint());
        // Or with a release's own, which an older database lacks and is not refused for.
        let own = b.with_data_migrations(&["Repair:One"]);
        assert_eq!(
            own.data_migrations().last().map(String::as_str),
            Some("Repair:One")
        );
        assert_eq!(own.fingerprint(), b.fingerprint());
        assert!(matches!(
            decide(&migrated(&["First1", "Second2"], &["SeedOne"]), &own),
            Ok(BaselineStep::AlreadyApplied { .. })
        ));
        // A row that is not an object (never one parse accepts) is left as it is.
        let mut odd = b.clone();
        odd.global_config = serde_json::json!(["not", "a", "row"]);
        assert_eq!(
            odd.with_global_config_values(&values).global_config(),
            &serde_json::json!(["not", "a", "row"])
        );
        Ok(())
    }

    #[test]
    fn previews_stop_at_a_character() {
        assert_eq!(preview("SELECT 1"), "SELECT 1");
        assert_eq!(preview(&"a".repeat(300)).len(), 200);
        assert_eq!(preview(&format!("{}é", "a".repeat(199))).len(), 199);
    }

    #[test]
    fn states_and_steps_serialize_with_a_kind() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_value(DatabaseState::Empty)?,
            serde_json::json!({"kind": "empty"})
        );
        let step = BaselineStep::Apply {
            from_statement: 3,
            statements: 9,
        };
        let value = serde_json::to_value(&step)?;
        assert_eq!(
            value,
            serde_json::json!({"kind": "apply", "fromStatement": 3, "statements": 9})
        );
        assert_eq!(serde_json::from_value::<BaselineStep>(value)?, step);
        Ok(())
    }

    #[test]
    fn bridge_migrations_are_ordered_in_baseline_and_online_ddl_safe(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let embedded = Baseline::embedded()?;
        assert_eq!(BRIDGE_TYPEORM_MIGRATIONS.len(), 2);
        let mut last_ts = i64::MIN;
        for bridge in BRIDGE_TYPEORM_MIGRATIONS {
            assert!(
                bridge.timestamp > last_ts,
                "bridge migration {} out of timestamp order",
                bridge.name
            );
            last_ts = bridge.timestamp;
            let found = embedded
                .typeorm_migrations()
                .iter()
                .find(|m| m.name == bridge.name)
                .ok_or_else(|| format!("{} missing from embedded baseline", bridge.name))?;
            assert_eq!(found.timestamp, bridge.timestamp);
            assert!(
                !split_statements(bridge.sql).is_empty(),
                "{} has no SQL statements",
                bridge.name
            );
            let violations = crate::validate_online_ddl(bridge.sql);
            assert!(
                violations.is_empty(),
                "{} violates OnlineDdl rules: {violations:?}",
                bridge.name
            );
        }
        Ok(())
    }

    #[test]
    fn any_historical_database_from_initial_migration_is_bridged_cleanly() -> Result<(), PgError> {
        let embedded = Baseline::embedded()?;
        let all_typeorm: BTreeSet<String> = embedded
            .typeorm_migrations()
            .iter()
            .map(|m| m.name.clone())
            .collect();
        let all_data: BTreeSet<String> = embedded.data_migrations().iter().cloned().collect();

        // 18.7.0 lacks the 2 post-18.7.0 TypeORM migrations and may lack the
        // background-swept `:Swept` data migration marker.
        let mut typeorm_18_7_0 = all_typeorm.clone();
        typeorm_18_7_0.remove("AddPostmortemMentionedByUserIds1809352000000");
        typeorm_18_7_0.remove("AddEnterpriseLicenseCustomerAccess1809353779000");
        let mut data_without_swept = all_data.clone();
        data_without_swept.remove("MergeBackExceptionsSplitByFailedLookups:Swept");
        let state_18_7_0 = DatabaseState::Migrated {
            typeorm_migrations: typeorm_18_7_0.clone(),
            data_migrations: data_without_swept.clone(),
        };

        // Raw `decide` still reports BehindBaseline so non-migrating pods wait.
        assert!(matches!(
            decide(&state_18_7_0, embedded),
            Err(PgError::BehindBaseline {
                missing: 2,
                first_missing
            }) if first_missing == "AddPostmortemMentionedByUserIds1809352000000"
        ));

        // `decide_with_bridge` plans both bridge migrations and succeeds.
        let (step, pending) = decide_with_bridge(&state_18_7_0, embedded)?;
        assert_eq!(
            step,
            BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: Vec::new()
            }
        );
        let pending_names: Vec<&str> = pending.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            pending_names,
            vec![
                "AddPostmortemMentionedByUserIds1809352000000",
                "AddEnterpriseLicenseCustomerAccess1809353779000",
            ]
        );

        // 18.6.0 lacks the 5 18.7.0 TypeORM migrations plus the 2 post-18.7.0 ones (7 total).
        let mut typeorm_18_6_0 = typeorm_18_7_0.clone();
        for name in [
            "AddAlertFlappingAndGroupingControls1809349000000",
            "AddAlertEpisodeFlappingIndex1809349010000",
            "AddAgentlessHostCollection1809350000000",
            "AddAgentlessHostCollectionIndexesAndKeys1809350010000",
            "OptimizeAlertAndIncidentCountIndexes1809351000000",
        ] {
            typeorm_18_6_0.remove(name);
        }
        let state_18_6_0 = DatabaseState::Migrated {
            typeorm_migrations: typeorm_18_6_0,
            data_migrations: data_without_swept.clone(),
        };
        let (step_18_6_0, pending_18_6_0) = decide_with_bridge(&state_18_6_0, embedded)?;
        assert_eq!(
            step_18_6_0,
            BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: Vec::new()
            }
        );
        assert_eq!(pending_18_6_0.len(), 7);
        assert_eq!(
            pending_18_6_0[0].name,
            "AddAlertFlappingAndGroupingControls1809349000000"
        );

        // 18.0.0 lacks all 157 post-18.0.0 schema migrations and any subset of data migrations.
        let typeorm_18_0_0: BTreeSet<String> = embedded
            .typeorm_migrations()
            .iter()
            .filter(|m| m.timestamp < 1_809_187_821_478)
            .map(|m| m.name.clone())
            .collect();
        let state_18_0_0 = DatabaseState::Migrated {
            typeorm_migrations: typeorm_18_0_0,
            data_migrations: BTreeSet::new(),
        };
        let (_, pending_18_0_0) = decide_with_bridge(&state_18_0_0, embedded)?;
        assert_eq!(pending_18_0_0.len(), 157);
        assert_eq!(pending_18_0_0[0].name, "AddShownImages1809187821478");

        // Partial bridge (only the second post-18.7.0 migration missing).
        let mut typeorm_partial = typeorm_18_7_0;
        typeorm_partial.insert("AddPostmortemMentionedByUserIds1809352000000".to_string());
        let state_partial = DatabaseState::Migrated {
            typeorm_migrations: typeorm_partial,
            data_migrations: data_without_swept,
        };
        let (_, pending_partial) = decide_with_bridge(&state_partial, embedded)?;
        assert_eq!(
            pending_partial
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            vec!["AddEnterpriseLicenseCustomerAccess1809353779000"]
        );

        // Any historical database (all the way back to InitialMigration1717605043663,
        // including 12.x with ZERO recorded data migrations) has ALL 1,389 post-initial
        // TypeORM schema migrations bridged cleanly and all 254 data migrations queued!
        let only_initial: BTreeSet<String> = ["InitialMigration1717605043663".to_string()]
            .into_iter()
            .collect();
        let state_from_initial = DatabaseState::Migrated {
            typeorm_migrations: only_initial,
            data_migrations: BTreeSet::new(),
        };
        let (_, pending_all) = decide_with_bridge(&state_from_initial, embedded)?;
        assert_eq!(pending_all.len(), 1_389);
        assert_eq!(pending_all[0].name, "MigrationName1717678334852");
        assert_eq!(
            pending_all[pending_all.len() - 1].name,
            "AddEnterpriseLicenseCustomerAccess1809353779000"
        );

        // A database with an empty `migrations` table (missing InitialMigration1717605043663)
        // is refused rather than silently re-running initial schema creation.
        let state_missing_initial = DatabaseState::Migrated {
            typeorm_migrations: BTreeSet::new(),
            data_migrations: BTreeSet::new(),
        };
        assert!(pending_bridge_migrations(&state_missing_initial, embedded).is_empty());
        assert!(matches!(
            decide_with_bridge(&state_missing_initial, embedded),
            Err(PgError::BehindBaseline {
                missing: 1_390,
                first_missing
            }) if first_missing == "InitialMigration1717605043663"
        ));
        Ok(())
    }

    #[test]
    fn background_worker_data_migration_markers_with_colon_are_not_required() -> Result<(), PgError>
    {
        let b = Baseline::parse(
            SCHEMA,
            TSV,
            "SeedOne\nMergeBackExceptionsSplitByFailedLookups:Swept\nUpdateGlobalConfigFromEnv\n",
            CONFIG,
        )?;
        assert_eq!(
            decide(&migrated(&["First1", "Second2"], &["SeedOne"]), &b)?,
            BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: Vec::new()
            }
        );
        // Real data migrations without `:` are still required.
        assert!(matches!(
            decide(
                &migrated(
                    &["First1", "Second2"],
                    &["MergeBackExceptionsSplitByFailedLookups:Swept"]
                ),
                &b
            ),
            Err(PgError::DataMigrationsBehind { missing }) if missing == ["SeedOne"]
        ));
        Ok(())
    }

    /// A column the frozen baseline holds NOT NULL is NOT NULL in the schema IR as well: the SDK
    /// and OpenAPI the IR generates say a read never holds null, and a write that sends null gets
    /// the column's default (#17115). A list's place - an `order` or `priority` - has none
    /// (#14400): the create fills it (`PgService::create` appends the record, as Node's
    /// `ListOrderMaintainer.planCreate` did).
    #[test]
    fn columns_the_baseline_holds_not_null_are_not_null_in_the_schema_ir() {
        let (mut checked, mut nullable) = (Vec::new(), Vec::new());
        for definition in SCHEMA_SQL.split("CREATE TABLE public.").skip(1) {
            let Some((name, columns)) = definition.split_once(" (\n") else {
                continue;
            };
            let Some(table) = crate::metadata::find_table(name.trim_matches('"')) else {
                continue;
            };
            let columns = columns.split("\n)").next().unwrap_or_default();
            for line in columns.lines().filter(|line| line.contains(" NOT NULL")) {
                let name = line.split_whitespace().next().unwrap_or_default();
                let Some(column) = crate::metadata::find_column(table, name.trim_matches('"'))
                else {
                    continue;
                };
                // Every record has these, and nobody writes them.
                if ["_id", "createdAt", "updatedAt", "version"].contains(&column.name) {
                    continue;
                }
                let name = format!("{}.{}", table.table_name, column.name);
                if column.nullable {
                    nullable.push(format!("{name}: {}", line.trim()));
                }
                checked.push(name);
            }
        }
        assert!(
            nullable.is_empty(),
            "nullable in the schema IR only:\n{}",
            nullable.join("\n")
        );
        assert!(checked.len() > 3_500, "{}", checked.len());
        for place in [
            "MonitorStatus.priority",
            "StatusPageResource.order",
            "AlertState.order",
        ] {
            assert!(checked.iter().any(|c| c == place), "{place} not checked");
        }
    }
}
