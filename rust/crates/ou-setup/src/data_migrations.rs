//! The data migration step of the migrate job, as the Node release runs it
//! (`Workers/Utils/DataMigration.ts`): which version ran the migrations
//! (`MigratedByRecord.ts`), the data migrations that have not run, one at a
//! time under the data migration lock, and the version the database is
//! migrated to (`MigratedVersion.record`).
//!
//! Every historical data migration shipped up through `18.7.6` is ported to
//! Rust and run in exact `DataMigrations/Index.ts` order whenever an upgrading
//! database does not yet record it: the 199 pre-`17.0.0` (and baseline-covered)
//! migrations ([`crate::migrations_pre17`]), `UpdateGlobalConfigFromEnv`
//! ([`crate::global_config`]), the 29 `17.x` migrations
//! ([`crate::migrations_17x`]), and the 25 `18.x` migrations
//! ([`crate::migrations_18x`]). This server's own ([`REPAIRS`]) run after them.

use crate::failure_log::{record_migration_failure, MigrationFailureType};
use crate::global_config::{
    update_global_config_from_env, CapacitySeed, UPDATE_GLOBAL_CONFIG_FROM_ENV,
};
use crate::migrated_version::record_migrated_version;
use crate::migrations_17x::{run_17x_data_migration, DomainDataMigrationRunner, MIGRATIONS_17X};
use crate::migrations_18x::{run_18x_data_migration, ClickHouseMigrationContext, MIGRATIONS_18X};
use crate::migrations_pre17::{run_pre17_data_migration, MIGRATIONS_PRE17};
use crate::run_record::RunRecorder;
use crate::{error_text, lock_error_message};
use ou_db_pg::migration_lock::{acquire_advisory_lock, release_advisory_lock};
use ou_db_pg::migration_lock_wait::LockWaits;
use ou_db_pg::migration_progress::{
    MigrationProgress, DATA_MIGRATION, MIGRATION_HEARTBEAT_INTERVAL,
};
use ou_db_pg::{
    AdvisoryLockPolicy, DATA_MIGRATIONS_RUN_BY_THIS_RELEASE, DATA_MIGRATION_ADVISORY_LOCK_ID,
};
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::{Connection, PgPool};
use std::collections::BTreeSet;
use std::time::Duration;

/// How long a run waits for another process's data migrations
/// (`DEFAULT_ADVISORY_LOCK_ACQUIRE_TIMEOUT_MS`).
pub const DATA_MIGRATION_LOCK_WAIT: Duration = Duration::from_secs(5 * 60);

/// Data migrations the Node release has none of: one-time repairs of what an earlier build of
/// this server stored wrongly, run after the Node release's by the domain runner. A new database
/// is made with them recorded. Each is named with a `:`, as the records of the workers' one-time
/// jobs are: a database without them is not taken for one an older release left half migrated.
pub const REPAIRS: [&str; 23] = [
    "Repair:SecurityEventsKeptAsLongAsTheirProject",
    "Repair:OwnMeasurementsAreNobodysFirstMetrics",
    "Repair:KubernetesCostsCountedOnce",
    "Repair:EmailsOfWorkflowRunsAreEncrypted",
    "Repair:UserTotpSecretsAreEncrypted",
    "Repair:SnmpTrapsFiledUnderTheirServices",
    "Repair:TablesNobodyReadsAreNotJudged",
    "Repair:RumApplicationsKnowTheirNewestRecording",
    "Repair:RecordsSayWhichKeyOrAssistantMadeThem",
    "Repair:ScrubRulesListTheAttributesTheyName",
    "Repair:ReplayPagePathsThatMatchNoPage",
    "Repair:TelemetryOfIncidentsAndAlerts",
    "Repair:LogsWithoutTheAddressesOfDevices",
    "Repair:OpenStackMonitorsWaitForTheCause",
    "Repair:MetricsOfPrivateRecordsSayNoneOfTheirFields",
    "Repair:NothingUnwatchedStaysOpen",
    "Repair:MembersWhomNoPageCouldReach",
    "Repair:InfrastructureDashboardsHaveTheirResourceType",
    "Repair:LatestRequestsFollowTheirSwitch",
    "Repair:FormerMonitorLogsAreMoved",
    "Repair:InvitedMembersVerifiedWithoutBilling",
    "Repair:DataChecksStandAsTheirAlertsDo",
    "Repair:AddressesNobodyProvedAreKnown",
];

/// The data migrations that read or write ClickHouse. A server that starts while it is away runs
/// the others, and leaves these until it answers (#17777).
const NEED_CLICKHOUSE: [&str; 45] = [
    "AddMetricEntityMinuteAggregateMaterializedViews",
    "AddIsEntrySpanToSpanTable",
    "BackfillAuditLogRootResource",
    "BackfillProductAnalyticsFromKeptSessions",
    "BackfillTelemetryMilestonesFromClickhouse",
    "ConvertAnalyticsTablesToCluster",
    "DropPreclusteredAnalyticsBackupTables",
    "DropTtlOnlyDropPartsFromMixedRetentionTables",
    "DropUnusedTelemetryTables",
    "KeepProductAnalyticsForTheLongestRetention",
    "MaterializeAttributeValuesIndex",
    "MigrateMetricAggregatesToStrictSchema",
    "ReadHashRoutesInProductAnalyticsEntryPages",
    "ReadWebAppVersionsInProductAnalyticsSessions",
    "RedactPersonalDataInProductAnalyticsPages",
    "RepairGoogleSecOpsDetectionSeverity",
    "RoundTtlToDayOnMixedRetentionTables",
    "ScrubProductAnalyticsAddresses",
    "ScrubSessionReplayAddresses",
    "AddAmortizedAndNetCostColumnsToCloudCost",
    "AddAuditLogWorkflowRunAsColumns",
    "CopyAuditLogWorkflowRunAsGiverColumns",
    "EndOnCallTimeLogsOfDeletedPolicies",
    "MaterializeSecurityEventCreatedAtIndex",
    "WithholdAuditRecordNamesInSecurityEvents",
    "AddMonitorStepIdToMetricTable",
    "DefaultAttributeKeysToMapKeys",
    "DropReplacedHistogramProjections",
    "DropTraceByIdAndExceptionGroupProjections",
    "LeaveStaleMarkersOutOfMetricRollups",
    "LetLightweightDeletesRebuildProjections",
    "MaterializeAttributeMapKeysIndex",
    "MaterializeSecurityScanArrivalIndexes",
    "RoundTtlToDayOnNetworkTrafficTables",
    "SetMeasuredCodecsOnTelemetryColumns",
    "TightenRumSessionIdBloomFilter",
    "UnpinDayPartitionsFromLongestRetention",
    "UnpinMonthPartitionsFromLongestRetention",
    "Repair:KubernetesCostsCountedOnce",
    "Repair:MetricsOfPrivateRecordsSayNoneOfTheirFields",
    "Repair:OwnMeasurementsAreNobodysFirstMetrics",
    "Repair:RecordsSayWhichKeyOrAssistantMadeThem",
    "Repair:RumApplicationsKnowTheirNewestRecording",
    "Repair:SecurityEventsKeptAsLongAsTheirProject",
    "Repair:SnmpTrapsFiledUnderTheirServices",
];

/// What a `MigratedBy` record's name starts with (`MIGRATED_BY_RECORD_PREFIX`).
const MIGRATED_BY_RECORD_PREFIX: &str = "MigratedBy:";

/// The longest name `DataMigrations` holds.
const MAX_RECORD_NAME_LENGTH: usize = 100;

/// The largest integer a JavaScript number holds exactly.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// Whether `version` names a release (`isRecordedVersion`).
fn is_recorded_version(version: &str) -> bool {
    let trimmed = version.trim();
    !trimmed.is_empty() && trimmed.to_lowercase() != "unknown" && !trimmed.contains(['\r', '\n'])
}

/// The newest timestamp a schema migration's name ends with
/// (`newestSchemaMigrationTimestamp`), as JavaScript reads the number.
pub fn newest_schema_migration_timestamp(names: &[&str]) -> Option<f64> {
    names
        .iter()
        .filter_map(|name| {
            let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            (digits >= 10)
                .then(|| name[name.len() - digits..].parse::<f64>().ok())
                .flatten()
                .filter(|timestamp| timestamp.is_finite() && *timestamp > 0.0)
        })
        .reduce(f64::max)
}

/// The name of the record a version writes the first time it runs the
/// migrations (`migratedByRecordName`): none for a version that is not
/// one, or a name `DataMigrations` cannot hold.
pub fn migrated_by_record_name(schema_timestamp: Option<f64>, version: &str) -> Option<String> {
    let version = version.trim();
    let timestamp = schema_timestamp?;
    if !is_recorded_version(version)
        || timestamp > MAX_SAFE_INTEGER
        || timestamp.fract() != 0.0
        || timestamp <= 0.0
    {
        return None;
    }
    let name = format!("{MIGRATED_BY_RECORD_PREFIX}{}:{version}", timestamp as u64);
    (ou_config::js::utf16_len(&name) <= MAX_RECORD_NAME_LENGTH).then_some(name)
}

/// What the data migration step did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DataMigrationReport {
    /// The `MigratedBy` record it wrote, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub migrated_by: Option<String>,
    /// The data migrations it ran (or, in a dry run, would run).
    pub ran: Vec<String>,
    /// The data migrations that wait for ClickHouse.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
    /// It recorded the version the database is migrated to.
    pub migrated_version_recorded: bool,
}

/// What `UpdateGlobalConfigFromEnv` writes, should it run.
#[derive(Clone, Copy)]
pub struct GlobalConfigUpdate<'a> {
    /// The mail and Twilio settings, or why they cannot be written.
    pub messaging: Result<&'a Map<String, Value>, &'a str>,
    /// The ClickHouse page's settings.
    pub capacity: &'a CapacitySeed,
}

impl std::fmt::Debug for GlobalConfigUpdate<'_> {
    /// The columns, not their values: they hold credentials.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let columns = self
            .messaging
            .map(|values| values.keys().map(String::as_str).collect::<Vec<_>>());
        f.debug_struct("GlobalConfigUpdate")
            .field("messaging", &columns)
            .field("capacity", self.capacity)
            .finish()
    }
}

/// What the data migration step reads and writes.
#[derive(Clone, Copy)]
pub struct DataMigrationStep<'a> {
    /// The version that runs.
    pub version: &'a str,
    /// The schema migrations this release ships, by name.
    pub schema_migrations: &'a [&'a str],
    /// What `UpdateGlobalConfigFromEnv` writes.
    pub global_config: GlobalConfigUpdate<'a>,
    /// `ENCRYPTION_SECRET`, used by pre-`17.0.0` data migrations that encrypt
    /// or HMAC keys (`AddDefaultGlobalConfig`, `HashMasterApiKey`,
    /// `HashProjectApiKeys`, `HashPresentedKeysForLookup`,
    /// `BackfillStatusPageSubscriberUnsubscribeColumns`).
    pub encryption_secret: &'a str,
    /// ClickHouse handle used by the pre-`17.0.0`, `17.x`, and `18.x`
    /// ClickHouse data migrations when upgrading an older database.
    pub clickhouse: Option<ClickHouseMigrationContext<'a>>,
    /// Domain-engine runner for the 39 domain-backed data migrations
    /// (30 pre-`17.0.0` + 9 `17.x`) in `ou-app` / `oneuptime`.
    pub domain_runner: Option<&'a dyn DomainDataMigrationRunner>,
    /// ClickHouse is away: the migrations that need it are left for a later run, and so is the
    /// version the database is migrated to.
    pub without_clickhouse: bool,
    /// How long it waits for another process's data migrations.
    pub lock_wait: Duration,
}

impl std::fmt::Debug for DataMigrationStep<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataMigrationStep")
            .field("version", &self.version)
            .field("schema_migrations", &self.schema_migrations)
            .field("global_config", &self.global_config)
            .field("encryption_secret", &"[REDACTED]")
            .field("clickhouse", &self.clickhouse)
            .field("domain_runner", &self.domain_runner)
            .field("without_clickhouse", &self.without_clickhouse)
            .field("lock_wait", &self.lock_wait)
            .finish()
    }
}

/// The names of the data migrations that ran.
async fn executed_names(pool: &PgPool) -> Result<BTreeSet<String>, sqlx::Error> {
    let names: Vec<String> =
        sqlx::query_scalar("SELECT \"name\" FROM \"DataMigrations\" WHERE \"executed\" = true")
            .fetch_all(pool)
            .await?;
    Ok(names.into_iter().filter(|name| !name.is_empty()).collect())
}

/// Records a data migration as run, as `DataMigrationService.create` does.
pub(crate) async fn record_executed(pool: &PgPool, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO \"DataMigrations\" (\"version\", \"name\", \"executed\", \"executedAt\", \"createdByActorType\") \
         VALUES (1, $1, true, now(), 'System')",
    )
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

/// Writes which version ran the migrations, once per version
/// (`recordMigratedBy`); never fails.
async fn record_migrated_by(
    pool: &PgPool,
    executed: Option<&BTreeSet<String>>,
    step: &DataMigrationStep<'_>,
) -> Option<String> {
    let executed = executed?;
    let name = migrated_by_record_name(
        newest_schema_migration_timestamp(step.schema_migrations),
        step.version,
    )?;
    if executed.contains(&name) {
        return None;
    }
    match record_executed(pool, &name).await {
        Ok(()) => Some(name),
        Err(err) => {
            tracing::debug!(
                "Could not record which version ran the migrations; after a rollback the Health page then says how many migrations are ahead, not which version applied them."
            );
            tracing::debug!("{err}");
            None
        }
    }
}

/// The data migrations this release runs that have not run.
fn pending(executed: Option<&BTreeSet<String>>) -> Vec<&'static str> {
    DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
        .iter()
        .chain(&REPAIRS)
        .copied()
        .filter(|name| executed.is_none_or(|executed| !executed.contains(*name)))
        .collect()
}

/// Says what a dry run of the step would do, and changes nothing: in the
/// database of `pool`, or in a new one (none), whose baseline records every
/// historical 18.x data migration and leaves `UpdateGlobalConfigFromEnv`
/// pending only when the configuration settings could not be seeded into the
/// baseline ([`crate::global_config::baseline_for`]).
pub async fn plan_data_migrations(
    pool: Option<&PgPool>,
    step: &DataMigrationStep<'_>,
) -> DataMigrationReport {
    let executed = match pool {
        Some(pool) => executed_names(pool).await.ok(),
        None => {
            let mut seeded: BTreeSet<String> = MIGRATIONS_PRE17
                .iter()
                .chain(MIGRATIONS_17X.iter())
                .chain(MIGRATIONS_18X.iter())
                .chain(&REPAIRS)
                .map(|name| (*name).to_string())
                .collect();
            if step.global_config.messaging.is_ok() {
                seeded.insert(UPDATE_GLOBAL_CONFIG_FROM_ENV.to_string());
            }
            Some(seeded)
        }
    };
    let migrated_by = executed.as_ref().and_then(|executed| {
        migrated_by_record_name(
            newest_schema_migration_timestamp(step.schema_migrations),
            step.version,
        )
        .filter(|name| !executed.contains(name))
    });
    DataMigrationReport {
        migrated_by,
        ran: pending(executed.as_ref())
            .into_iter()
            .map(str::to_string)
            .collect(),
        ..DataMigrationReport::default()
    }
}

/// Runs the data migration step as the Node release's migrate job does;
/// a migration that fails stops the run, with the Node release's words.
pub async fn run_data_migrations(
    pool: &PgPool,
    recorder: &RunRecorder,
    step: &DataMigrationStep<'_>,
) -> Result<DataMigrationReport, String> {
    let executed = match executed_names(pool).await {
        Ok(executed) => Some(executed),
        Err(err) => {
            tracing::error!(
                "Could not read which data migrations have run; asking about each in turn."
            );
            tracing::error!("{err}");
            None
        }
    };
    let migrated_by = record_migrated_by(pool, executed.as_ref(), step).await;
    let (left, pending): (Vec<&str>, Vec<&str>) = pending(executed.as_ref())
        .into_iter()
        .partition(|name| step.without_clickhouse && NEED_CLICKHOUSE.contains(name));
    let mut report = DataMigrationReport {
        migrated_by,
        left: left.into_iter().map(str::to_string).collect(),
        ..DataMigrationReport::default()
    };
    if pending.is_empty() {
        tracing::debug!("No data migration is pending.");
        report.migrated_version_recorded = has_migrated(pool, step).await;
        return Ok(report);
    }

    let mut lock = match pool.acquire().await {
        Ok(conn) => conn.detach(),
        Err(err) => return Err(lock_failed(recorder, err.to_string()).await),
    };
    let policy = AdvisoryLockPolicy {
        wait_timeout: step.lock_wait,
        ..AdvisoryLockPolicy::migrations()
    };
    if let Err(err) =
        acquire_advisory_lock(&mut lock, DATA_MIGRATION_ADVISORY_LOCK_ID, policy).await
    {
        let _ = lock.close().await;
        let message = lock_error_message(&err, "the data migration lock", "the data migrations");
        return Err(lock_failed(recorder, message).await);
    }
    let outcome = run_pending(pool, recorder, step, &pending, &mut report).await;
    release_advisory_lock(&mut lock, DATA_MIGRATION_ADVISORY_LOCK_ID).await;
    let _ = lock.close().await;
    outcome?;

    report.migrated_version_recorded = has_migrated(pool, step).await;
    recorder.migrations_ended().await;
    Ok(report)
}

/// Records the version the database is migrated to, unless some of it still waits for ClickHouse.
async fn has_migrated(pool: &PgPool, step: &DataMigrationStep<'_>) -> bool {
    !step.without_clickhouse && record_migrated_version(pool, step.version).await
}

/// The data migrations did not run: the lock could not be taken. The run
/// fails with the error, as the Node release's does.
async fn lock_failed(recorder: &RunRecorder, message: String) -> String {
    recorder.fail(&message).await;
    message
}

/// Runs `pending` in order, under the lock.
async fn run_pending(
    pool: &PgPool,
    recorder: &RunRecorder,
    step: &DataMigrationStep<'_>,
    pending: &[&str],
    report: &mut DataMigrationReport,
) -> Result<(), String> {
    let waits = LockWaits::of_pool(pool).await;
    for (index, name) in pending.iter().enumerate() {
        let has_run: Result<bool, String> = async {
            // Asked again under the lock: another process may have run it.
            let executed = executed_names(pool).await.map_err(error_text)?;
            if executed.contains(*name) {
                return Ok(false);
            }
            let progress = MigrationProgress::start(
                DATA_MIGRATION,
                name,
                index + 1,
                pending.len(),
                &waits,
                MIGRATION_HEARTBEAT_INTERVAL,
            );
            recorder
                .migration_started(name, index + 1, pending.len())
                .await;
            run_one(pool, name, step).await?;
            progress.finished();
            Ok(true)
        }
        .await;
        match has_run {
            Ok(false) => tracing::debug!("Skipping Database Migration:{name}"),
            Ok(true) => report.ran.push((*name).to_string()),
            Err(message) => {
                tracing::error!("Database Migration Failed:{name}");
                tracing::error!("{message}");
                record_migration_failure(
                    pool,
                    name,
                    MigrationFailureType::DataMigration,
                    &message,
                    step.version,
                )
                .await;
                recorder.fail(&message).await;
                return Err(format!(
                    "Data migration \"{name}\" failed; halting the migration chain (every migration after it is skipped until this one succeeds). Underlying error: {message}"
                ));
            }
        }
    }
    Ok(())
}

/// Runs one pending data migration, and records that it ran.
async fn run_one(pool: &PgPool, name: &str, step: &DataMigrationStep<'_>) -> Result<(), String> {
    if name == UPDATE_GLOBAL_CONFIG_FROM_ENV {
        update_global_config_from_env(
            pool,
            step.global_config.messaging,
            step.global_config.capacity,
        )
        .await?;
    } else if REPAIRS.contains(&name) {
        step.domain_runner
            .ok_or("a repair requires a domain migration runner, which was not provided")?
            .run_domain_migration(name)
            .await?;
    } else if let Some(result) = run_pre17_data_migration(
        name,
        pool,
        step.encryption_secret,
        step.clickhouse,
        step.domain_runner,
    )
    .await
    {
        result?;
    } else if let Some(result) =
        run_17x_data_migration(name, pool, step.clickhouse, step.domain_runner).await
    {
        result?;
    } else {
        run_18x_data_migration(name, pool, step.clickhouse).await?;
    }
    record_executed(pool, name)
        .await
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrated_version::read_migrated_version;
    use crate::migrations_17x::DomainMigrationFuture;
    use crate::run_record::RunPhase;
    use crate::test_support::{migrated, node_fixture, refuse, TestResult};
    use ou_db_pg::migration_progress::format_migration_duration;
    use ou_db_pg::Baseline;
    use ou_testkit::TestPgDatabase;
    use serde_json::json;

    /// The settings `UpdateGlobalConfigFromEnv` writes in these tests.
    fn messaging() -> Map<String, Value> {
        let mut values = Map::new();
        values.insert("smtpUsername".into(), json!("fixture-user"));
        values
    }

    fn step<'a>(
        schema_migrations: &'a [&'a str],
        messaging: Result<&'a Map<String, Value>, &'a str>,
        capacity: &'a CapacitySeed,
        lock_wait: Duration,
    ) -> DataMigrationStep<'a> {
        DataMigrationStep {
            version: "18.8.0",
            schema_migrations,
            global_config: GlobalConfigUpdate {
                messaging,
                capacity,
            },
            encryption_secret: "test-encryption-secret",
            clickhouse: None,
            domain_runner: None,
            without_clickhouse: false,
            lock_wait,
        }
    }

    /// The baseline's schema migrations, by name.
    fn schema_migrations() -> Result<Vec<&'static str>, ou_db_pg::PgError> {
        Ok(Baseline::embedded()?
            .typeorm_migrations()
            .iter()
            .map(|migration| migration.name.as_str())
            .collect())
    }

    /// The `DataMigrations` row named `name`, as JSON; null when there is none.
    async fn record(pool: &PgPool, name: &str) -> Result<Value, sqlx::Error> {
        let row: Option<Value> = sqlx::query_scalar(
            "SELECT row_to_json(d) FROM \"DataMigrations\" d WHERE \"name\" = $1",
        )
        .bind(name)
        .fetch_optional(pool)
        .await?;
        Ok(row.unwrap_or(Value::Null))
    }

    /// Leaves `UpdateGlobalConfigFromEnv` pending, as a database an earlier
    /// Rust release made has it.
    async fn leave_pending(pool: &PgPool) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM \"DataMigrations\" WHERE \"name\" = $1")
            .bind(UPDATE_GLOBAL_CONFIG_FROM_ENV)
            .execute(pool)
            .await?;
        sqlx::query("UPDATE \"GlobalConfig\" SET \"version\" = 1")
            .execute(pool)
            .await?;
        Ok(())
    }

    async fn recorder_of(pool: &PgPool) -> RunRecorder {
        let recorder = RunRecorder::begin_job("18.8.0");
        recorder.use_pool(pool).await;
        recorder.enter_phase(RunPhase::DataMigration).await;
        recorder
    }

    async fn run_row(pool: &PgPool, recorder: &RunRecorder) -> Result<Value, sqlx::Error> {
        sqlx::query_scalar("SELECT row_to_json(r) FROM \"MigrationRun\" r WHERE \"_id\" = $1")
            .bind(recorder.id().await)
            .fetch_one(pool)
            .await
    }

    #[tokio::test]
    async fn a_new_database_has_only_its_version_to_record() -> TestResult {
        ou_testkit::trace_everything();
        let fixture = node_fixture()?;
        let node = &fixture["runs"][0]["rows"]["dataMigrations"];
        let names = schema_migrations()?;
        let messaging = messaging();
        let capacity = CapacitySeed::default();
        let step = step(&names, Ok(&messaging), &capacity, DATA_MIGRATION_LOCK_WAIT);
        let migrated_by = node[0]["name"].as_str().unwrap_or_default().to_string();
        assert!(migrated_by.starts_with(MIGRATED_BY_RECORD_PREFIX));

        // A dry run, of a new database and of this one.
        let planned = DataMigrationReport {
            migrated_by: Some(migrated_by.clone()),
            ..DataMigrationReport::default()
        };
        assert_eq!(plan_data_migrations(None, &step).await, planned);
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        assert_eq!(plan_data_migrations(Some(&pool), &step).await, planned);
        assert_eq!(record(&pool, &migrated_by).await?, Value::Null);

        let recorder = recorder_of(&pool).await;
        let report = run_data_migrations(&pool, &recorder, &step).await?;
        assert_eq!(
            report,
            DataMigrationReport {
                migrated_version_recorded: true,
                ..planned
            }
        );
        // As the Node release writes it.
        let written = record(&pool, &migrated_by).await?;
        for column in [
            "version",
            "executed",
            "createdByActorType",
            "createdByUserId",
            "deletedAt",
        ] {
            assert_eq!(written[column], node[0][column], "{column}");
        }
        assert_ne!(written["executedAt"], Value::Null);

        // Once.
        let again = run_data_migrations(&pool, &recorder, &step).await?;
        assert_eq!(again, DataMigrationReport::default());
        assert_eq!(
            plan_data_migrations(Some(&pool), &step).await,
            DataMigrationReport::default()
        );
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_migration_left_pending_runs_once() -> TestResult {
        ou_testkit::trace_everything();
        let fixture = node_fixture()?;
        let node = &fixture["runs"][0]["rows"]["dataMigrations"][1];
        let messaging = messaging();
        let capacity = CapacitySeed::default();
        let step = step(&[], Ok(&messaging), &capacity, DATA_MIGRATION_LOCK_WAIT);
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        leave_pending(&pool).await?;
        assert_eq!(
            plan_data_migrations(Some(&pool), &step).await.ran,
            [UPDATE_GLOBAL_CONFIG_FROM_ENV]
        );

        let recorder = recorder_of(&pool).await;
        assert!(format!("{step:?}").contains("messaging: Ok([\"smtpUsername\"])"));
        assert!(!format!("{step:?}").contains("fixture-user"));
        assert!(!format!("{step:?}").contains("test-encryption-secret"));
        let report = run_data_migrations(&pool, &recorder, &step).await?;
        assert_eq!(report.ran, [UPDATE_GLOBAL_CONFIG_FROM_ENV]);
        assert_eq!(report.migrated_by, None);
        let written = record(&pool, UPDATE_GLOBAL_CONFIG_FROM_ENV).await?;
        assert_eq!(node["name"], UPDATE_GLOBAL_CONFIG_FROM_ENV);
        for column in [
            "version",
            "executed",
            "createdByActorType",
            "createdByUserId",
            "deletedAt",
        ] {
            assert_eq!(written[column], node[column], "{column}");
        }
        let settings: Value = sqlx::query_scalar("SELECT row_to_json(g) FROM \"GlobalConfig\" g")
            .fetch_one(&pool)
            .await?;
        assert_eq!(settings["smtpUsername"], "fixture-user");
        assert_eq!(settings["version"], 2);
        let run = run_row(&pool, &recorder).await?;
        assert_eq!(run["status"], "Running");
        assert_eq!(run["migrationName"], Value::Null);

        let again = run_data_migrations(&pool, &recorder, &step).await?;
        assert!(again.ran.is_empty());
        pool.close().await;
        Ok(())
    }

    #[derive(Debug, Default)]
    struct RanBy(std::sync::Mutex<Vec<String>>);

    impl DomainDataMigrationRunner for RanBy {
        fn run_domain_migration<'a>(&'a self, name: &'a str) -> DomainMigrationFuture<'a> {
            Box::pin(async move {
                self.0.lock().map_err(error_text)?.push(name.to_string());
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn an_older_database_is_repaired_once() -> TestResult {
        ou_testkit::trace_everything();
        let messaging = messaging();
        let capacity = CapacitySeed::default();
        let step = step(&[], Ok(&messaging), &capacity, DATA_MIGRATION_LOCK_WAIT);
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        sqlx::query("DELETE FROM \"DataMigrations\" WHERE \"name\" = ANY($1)")
            .bind(REPAIRS.map(str::to_string))
            .execute(&pool)
            .await?;
        let recorder = recorder_of(&pool).await;
        let without_runner = run_data_migrations(&pool, &recorder, &step).await;
        assert!(without_runner.is_err_and(|err| err.contains("requires a domain migration runner")));

        let runner = RanBy::default();
        let step = DataMigrationStep {
            domain_runner: Some(&runner),
            ..step
        };
        let log = ou_testkit::CapturedLog::default();
        let listening = log.listen();
        let report = run_data_migrations(&pool, &recorder, &step).await?;
        assert_eq!(report.ran, REPAIRS);
        drop(listening);
        // Each says that it starts and that it is done, in the words the doctor reads.
        let migration = format!("data migration {} (1 of {})", REPAIRS[0], REPAIRS.len());
        for said in [
            format!("Applying {migration}."),
            format!("Applied {migration} in "),
        ] {
            let mut lines = log.lines();
            lines.retain(|line| line.contains(&said) && line.contains("operator_notice=true"));
            assert_eq!(lines.len(), 1, "{said} in {:?}", log.lines());
        }
        let again = run_data_migrations(&pool, &recorder, &step).await?;
        assert!(again.ran.is_empty());
        assert_eq!(*runner.0.lock().map_err(error_text)?, REPAIRS);
        pool.close().await;
        Ok(())
    }

    /// #17777: a server that starts while ClickHouse is away brings PostgreSQL's data to its
    /// release, and ClickHouse's once it answers.
    #[tokio::test]
    async fn what_needs_clickhouse_is_left_for_later_while_it_is_away() -> TestResult {
        ou_testkit::trace_everything();
        let messaging = messaging();
        let capacity = CapacitySeed::default();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        sqlx::query("DELETE FROM \"DataMigrations\"")
            .execute(&pool)
            .await?;
        let before = read_migrated_version(&pool).await;
        let runner = RanBy::default();
        let step = DataMigrationStep {
            version: "99.1.0",
            domain_runner: Some(&runner),
            without_clickhouse: true,
            ..step(&[], Ok(&messaging), &capacity, DATA_MIGRATION_LOCK_WAIT)
        };
        let (need_it, others): (Vec<&str>, Vec<&str>) = pending(None)
            .into_iter()
            .partition(|name| NEED_CLICKHOUSE.contains(name));
        let recorder = recorder_of(&pool).await;
        let report = run_data_migrations(&pool, &recorder, &step).await?;
        assert_eq!(report.left, need_it);
        assert_eq!(report.ran, others);
        assert!(!report.migrated_version_recorded);
        assert_eq!(read_migrated_version(&pool).await, before);
        let recorded = executed_names(&pool).await?;
        assert!(NEED_CLICKHOUSE.iter().all(|name| !recorded.contains(*name)));

        // Nothing but them is left for the next run.
        let again = run_data_migrations(&pool, &recorder, &step).await?;
        assert_eq!((again.ran.len(), again.left), (0, report.left));
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_migration_that_fails_stops_the_run() -> TestResult {
        ou_testkit::trace_everything();
        let capacity = CapacitySeed::default();
        let refused = "Hostname [nope] is not in valid format.";
        let step = step(&[], Err(refused), &capacity, DATA_MIGRATION_LOCK_WAIT);
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        leave_pending(&pool).await?;
        // A dry run of a new database says it would run it.
        assert_eq!(
            plan_data_migrations(None, &step).await.ran,
            [UPDATE_GLOBAL_CONFIG_FROM_ENV]
        );

        let recorder = recorder_of(&pool).await;
        // Its settings are never said, but for their columns.
        assert!(format!("{step:?}")
            .contains("messaging: Err(\"Hostname [nope] is not in valid format.\")"));
        let failed = run_data_migrations(&pool, &recorder, &step).await;
        assert_eq!(
            failed,
            Err(format!(
                "Data migration \"UpdateGlobalConfigFromEnv\" failed; halting the migration chain (every migration after it is skipped until this one succeeds). Underlying error: {refused}"
            ))
        );
        let run = run_row(&pool, &recorder).await?;
        assert_eq!(run["status"], "Failed");
        assert_eq!(run["errorMessage"], refused);
        let failure: Value = sqlx::query_scalar(
            "SELECT row_to_json(f) FROM \"MigrationFailure\" f WHERE \"migrationName\" = $1",
        )
        .bind(UPDATE_GLOBAL_CONFIG_FROM_ENV)
        .fetch_one(&pool)
        .await?;
        assert_eq!(failure["migrationType"], "DataMigration");
        assert_eq!(failure["errorMessage"], refused);
        assert_eq!(
            record(&pool, UPDATE_GLOBAL_CONFIG_FROM_ENV).await?,
            Value::Null
        );

        // A record the database refuses fails it too, after its update.
        refuse(&pool, "DataMigrations", "INSERT").await?;
        let messaging = messaging();
        let names = schema_migrations()?;
        let unrecorded = run_data_migrations(
            &pool,
            &RunRecorder::begin_job("18.8.0"),
            &DataMigrationStep {
                global_config: GlobalConfigUpdate {
                    messaging: Ok(&messaging),
                    capacity: &capacity,
                },
                schema_migrations: &names,
                ..step
            },
        )
        .await;
        assert!(unrecorded.is_err_and(|err| err.contains("refused by the test")));
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn another_process_running_them_is_waited_for() -> TestResult {
        ou_testkit::trace_everything();
        let messaging = messaging();
        let capacity = CapacitySeed::default();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        leave_pending(&pool).await?;
        let mut holder = pool.acquire().await?.detach();
        acquire_advisory_lock(
            &mut holder,
            DATA_MIGRATION_ADVISORY_LOCK_ID,
            AdvisoryLockPolicy::migrations(),
        )
        .await?;

        // Not for longer than it may wait.
        let recorder = recorder_of(&pool).await;
        let impatient = step(&[], Ok(&messaging), &capacity, Duration::from_millis(200));
        let gave_up = run_data_migrations(&pool, &recorder, &impatient).await;
        assert!(gave_up.as_ref().is_err_and(|err| err.starts_with(
            "Gave up after 0 s waiting for another OneUptime process to finish the data migrations: it still holds the data migration lock (Postgres session "
        )));
        assert_eq!(
            run_row(&pool, &recorder).await?["errorMessage"],
            json!(gave_up.err())
        );

        // What it ran meanwhile is not run again.
        let patient = step(&[], Ok(&messaging), &capacity, Duration::from_secs(30));
        let follower = RunRecorder::begin_job("18.8.0");
        let (report, ()) = tokio::join!(run_data_migrations(&pool, &follower, &patient), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = record_executed(&pool, UPDATE_GLOBAL_CONFIG_FROM_ENV).await;
            release_advisory_lock(&mut holder, DATA_MIGRATION_ADVISORY_LOCK_ID).await;
        });
        assert!(report?.ran.is_empty());
        let _ = holder.close().await;
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_database_that_cannot_be_asked_stops_the_run() -> TestResult {
        ou_testkit::trace_everything();
        let messaging = messaging();
        let capacity = CapacitySeed::default();
        let step = step(&[], Ok(&messaging), &capacity, DATA_MIGRATION_LOCK_WAIT);
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        // Which migrations ran cannot be read: each is said to be pending.
        assert_eq!(
            plan_data_migrations(Some(&pool), &step).await,
            DataMigrationReport {
                ran: DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
                    .iter()
                    .chain(&REPAIRS)
                    .map(|name| (*name).to_string())
                    .collect(),
                ..DataMigrationReport::default()
            }
        );
        pool.close().await;
        let failed = run_data_migrations(&pool, &RunRecorder::begin_job("18.8.0"), &step).await;
        assert!(failed.is_err_and(|err| err.contains("closed")));
        Ok(())
    }

    #[test]
    fn durations_are_said_as_the_node_release_says_them() {
        assert_eq!(
            format_migration_duration(Duration::from_micros(47_400)),
            "47ms"
        );
        assert_eq!(
            format_migration_duration(Duration::from_millis(999)),
            "999ms"
        );
        assert_eq!(
            format_migration_duration(Duration::from_millis(21_400)),
            "21s"
        );
        assert_eq!(format_migration_duration(Duration::from_secs(185)), "3m05s");
        assert_eq!(
            format_migration_duration(Duration::from_secs(3_720)),
            "1h02m"
        );
    }

    #[test]
    fn the_migrated_by_record_is_named_as_the_node_release_names_it() {
        let names = [
            "InitialMigration1717605043663",
            "AddEnterpriseLicenseCustomerAccess1809353779000",
            "NoTimestamp",
            "Short123456789",
        ];
        let newest = newest_schema_migration_timestamp(&names);
        assert_eq!(newest, Some(1_809_353_779_000.0));
        assert_eq!(
            migrated_by_record_name(newest, " 18.8.0 ").as_deref(),
            Some("MigratedBy:1809353779000:18.8.0")
        );
        assert_eq!(migrated_by_record_name(newest, "unknown"), None);
        assert_eq!(migrated_by_record_name(newest, "18.8\n0"), None);
        assert_eq!(migrated_by_record_name(newest, ""), None);
        assert_eq!(migrated_by_record_name(None, "18.8.0"), None);
        assert_eq!(migrated_by_record_name(Some(1e20), "18.8.0"), None);
        assert_eq!(migrated_by_record_name(Some(1.5), "18.8.0"), None);
        assert_eq!(migrated_by_record_name(Some(-1.0), "18.8.0"), None);
        assert_eq!(migrated_by_record_name(newest, &"9".repeat(80)), None);
        assert_eq!(newest_schema_migration_timestamp(&["Zero0000000000"]), None);
    }

    #[test]
    fn only_what_has_not_run_is_pending() {
        // The Node release's, then this server's repairs.
        let all = [DATA_MIGRATIONS_RUN_BY_THIS_RELEASE, &REPAIRS].concat();
        assert_eq!(pending(None), all);
        let all_ran: BTreeSet<String> = all.iter().map(|name| (*name).to_string()).collect();
        assert!(pending(Some(&all_ran)).is_empty());
        assert_eq!(pending(Some(&BTreeSet::new())), all);
        let mut only_historical_ran: BTreeSet<String> = MIGRATIONS_PRE17
            .iter()
            .chain(MIGRATIONS_17X.iter())
            .chain(MIGRATIONS_18X.iter())
            .chain(&REPAIRS)
            .map(|name| (*name).to_string())
            .collect();
        assert_eq!(
            pending(Some(&only_historical_ran)),
            [UPDATE_GLOBAL_CONFIG_FROM_ENV]
        );
        only_historical_ran.remove("ClearServiceOnProviderLlmCostBudgets");
        assert_eq!(
            pending(Some(&only_historical_ran)),
            [
                UPDATE_GLOBAL_CONFIG_FROM_ENV,
                "ClearServiceOnProviderLlmCostBudgets",
            ]
        );
    }
}
