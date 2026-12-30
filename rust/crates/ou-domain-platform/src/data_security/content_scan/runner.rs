//! One store's content scan, and the schedule that queues them (`claimDueStores` and `scanStore`
//! of Node's `DataSecurityRunner.ts`, at `9d77202ce4e`).

use super::super::data_type_proving::get_shadow_detectors_for_store;
use super::super::jobs::{queue_evaluation, queue_store_scan};
use super::super::kinds::{kind, kind_info, name_in_cloud, provider};
use super::bigquery::{parse_bigquery_target, sample_bigquery_dataset};
use super::claim::{claim_due_stores, is_scannable_by_workers, STORES_CLAIMED_PER_RUN};
use super::findings::{record_content_scan, record_failed_scan, ScanOf, FAILED, SKIPPED};
use super::model_files::create_server_model_context;
use super::object_store::{
    list_azure_blob_containers, sample_object_store, sample_storage_account,
    AwsS3ObjectStoreReader, AzureBlobObjectStoreReader, GcsObjectStoreReader, ObjectStoreReader,
};
use super::sampler::{sample_database, ContentScanResult};
use super::search_store::sample_search_store;
use super::setup::{scan_setup, ScanSetup};
use crate::data_observability::collection::{
    database_connection_approval, ApprovedHosts, DatabaseHostGuard,
};
use crate::data_security::response::NO_CLOUDS_ON_THIS_SERVER;
use chrono::{DateTime, Duration, Utc};
use ou_config::EnvSource;
use ou_data_classifier::ner_model::BudgetScope;
use ou_db_pg::trial_features::{TrialFeatureGate, TrialHeldBackFeature};
use ou_db_pg::PgService;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_runtime::job_places::WaitsOutside;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What a store with no way to read it is recorded as.
const NO_WAY_IN: &str = "Content scanning needs the connection's content permission, or a connection string for a store you run.";

/// What a cloud's store is recorded as while its connection is turned off.
const CONNECTION_OFF: &str = "The store's cloud connection is turned off, so OneUptime does not read what the store holds. Turn the connection on in Cloud, under Connect.";

/// What a cloud's store with no id there is recorded as.
const NO_CLOUD_ID: &str =
    "OneUptime does not know this store's id in its cloud, so its content cannot be scanned.";

/// What a scan reaches.
#[derive(Debug, Clone, Copy)]
pub struct ScanContext<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Where the server may open a database or search connection.
    pub guard: &'a dyn DatabaseHostGuard,
    /// The key connection strings and cloud secrets are encrypted with, and the one before it.
    pub secrets: (&'a str, Option<&'a str>),
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`).
    pub trial_gate: &'a dyn TrialFeatureGate,
    /// The clouds a cloud's own store is read in: a server without them reads none.
    pub clouds: Option<&'a Clouds>,
    /// Whether this server is OneUptime Cloud (`IsBillingEnabled`), which sets Search posture
    /// `readFrom` to `"Internet"` vs `"Network"`.
    pub is_billing_enabled: bool,
    /// Process environment for `DATA_SECURITY_MODEL_DIRECTORY`.
    pub env: Option<&'a EnvSource>,
}

/// How a scan ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanOutcome {
    /// It read the store, and wrote this many findings.
    Read {
        /// The tables, objects, or indices read.
        tables: u64,
        /// The findings written.
        findings: u64,
    },
    /// It could not, and the store says why.
    NotRead(String),
    /// The store is not one to scan, or stopped being one while it was read: nothing is written.
    NotScanned,
}

/// Claims the stores that are due and queues a job for each. Returns how many were queued.
pub async fn queue_due_scans(pool: &PgPool, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let due = claim_due_stores(pool, STORES_CLAIMED_PER_RUN, now).await?;
    let mut queued = 0;
    for store in &due {
        if queue_store_scan(pool, store.project_id, store.data_store_id).await {
            queued += 1;
        }
    }
    Ok(queued)
}

struct Store {
    kind: String,
    region: String,
    cloud_account_number: String,
    provider_resource_id: String,
    connection_string: Option<String>,
    cloud_connection_id: Option<Uuid>,
    cloud_connection_provider: Option<String>,
    cloud_connection_config: Option<Value>,
    cloud_connection_secrets: Option<String>,
    has_cloud_content: bool,
    is_connection_off: bool,
    exclusions: Vec<String>,
    previous_state: Option<Map<String, Value>>,
}

impl Store {
    /// What a scan reads the store through, and whether that lets one in.
    fn way_in(&self) -> (Option<&str>, Option<Uuid>, bool, bool) {
        (
            self.connection_string.as_deref(),
            self.cloud_connection_id,
            self.is_connection_off,
            self.has_cloud_content,
        )
    }
}

async fn read_store(
    ctx: &ScanContext<'_>,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<Store>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT s."kind", s."region", s."cloudAccountNumber", s."providerResourceId",
                  s."connectionString", s."scanExclusions", s."contentScanState",
                  s."cloudConnectionId", c."provider" AS "connProvider",
                  c."config" AS "connConfig", c."secrets" AS "connSecrets",
                  COALESCE(c."config"->>'dataSecurity' = 'content', false) AS "hasCloudContent",
                  COALESCE(NOT c."isEnabled", false) AS "isConnectionOff"
           FROM "DataStore" s
           LEFT JOIN "CloudConnection" c ON c."_id" = s."cloudConnectionId"
             AND c."projectId" = s."projectId" AND c."deletedAt" IS NULL
           WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(project_id)
    .fetch_optional(ctx.pool)
    .await?;
    row.map(|row| {
        let exclusions: Option<Value> = row.try_get("scanExclusions")?;
        let state: Option<Value> = row.try_get("contentScanState")?;
        Ok(Store {
            kind: row.try_get("kind")?,
            region: row
                .try_get::<Option<String>, _>("region")?
                .unwrap_or_default(),
            cloud_account_number: row
                .try_get::<Option<String>, _>("cloudAccountNumber")?
                .unwrap_or_default(),
            provider_resource_id: row
                .try_get::<Option<String>, _>("providerResourceId")?
                .unwrap_or_default(),
            connection_string: row
                .try_get::<Option<String>, _>("connectionString")?
                .filter(|text| !text.is_empty()),
            cloud_connection_id: row.try_get("cloudConnectionId")?,
            cloud_connection_provider: row.try_get("connProvider")?,
            cloud_connection_config: row.try_get("connConfig")?,
            cloud_connection_secrets: row.try_get("connSecrets")?,
            has_cloud_content: row.try_get("hasCloudContent")?,
            is_connection_off: row.try_get("isConnectionOff")?,
            exclusions: exclusions
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            previous_state: state.and_then(|v| match v {
                Value::Object(map) => Some(map),
                _ => None,
            }),
        })
    })
    .transpose()
}

/// The engine a self-managed database is sampled with here.
fn engine_of(kind_name: &str) -> Option<&'static str> {
    match kind_name {
        kind::POSTGRESQL => Some("postgresql"),
        kind::MYSQL => Some("mysql"),
        kind::SQL_SERVER => Some("sqlserver"),
        _ => None,
    }
}

/// Where this server may connect for a connection string (`assertDatabaseConnectionAllowed`).
async fn approval_of<'a>(
    guard: &'a dyn DatabaseHostGuard,
    engine: &str,
    connection_string: &str,
) -> Result<ApprovedHosts<'a>, String> {
    database_connection_approval(guard, engine, connection_string).await
}

/// What reading a store came to.
enum Sampled {
    Read(Box<ContentScanResult>),
    /// Nothing could read it: its status and why, and whether only a newer server will.
    Not {
        status: &'static str,
        why: String,
        is_for_later: bool,
    },
}

fn read_self_managed_connection_string(
    stored: &str,
    secret: &str,
    previous: Option<&str>,
) -> Result<String, String> {
    ou_crypto::try_read_stored_value(stored, secret, previous)
        .map_err(|error| format!("The store's connection string could not be read: {error}"))
}

async fn sample_store(
    ctx: &ScanContext<'_>,
    project_id: Uuid,
    store: &Store,
    setup: &ScanSetup,
) -> Sampled {
    let not = |status, why: String, is_for_later| Sampled::Not {
        status,
        why,
        is_for_later,
    };
    let is_self_managed =
        kind_info(&store.kind).is_some_and(|info| info.provider == provider::SELF_MANAGED);

    if is_self_managed {
        let Some(stored) = &store.connection_string else {
            return not(SKIPPED, NO_WAY_IN.to_string(), true);
        };
        let (secret, previous) = ctx.secrets;
        let connection_string = match read_self_managed_connection_string(stored, secret, previous)
        {
            Ok(connection_string) => connection_string,
            Err(why) => {
                return not(FAILED, why, false);
            }
        };

        if matches!(store.kind.as_str(), kind::ELASTICSEARCH | kind::OPENSEARCH) {
            let read_from = if ctx.is_billing_enabled {
                "Internet"
            } else {
                "Network"
            };
            return match sample_search_store(
                &store.kind,
                &connection_string,
                ctx.guard,
                read_from,
                &store.exclusions,
                store.previous_state.as_ref(),
                setup,
            )
            .await
            {
                Ok(result) => Sampled::Read(Box::new(result)),
                Err(error) => not(FAILED, error, false),
            };
        }

        let Some(engine) = engine_of(&store.kind) else {
            return not(SKIPPED, NO_WAY_IN.to_string(), true);
        };
        let approved = match approval_of(ctx.guard, engine, &connection_string).await {
            Ok(approved) => approved,
            Err(refusal) => return not(FAILED, refusal, false),
        };
        return match sample_database(
            engine,
            &connection_string,
            &approved,
            &store.exclusions,
            store.previous_state.as_ref(),
            setup,
        )
        .await
        {
            Ok(result) => Sampled::Read(Box::new(result)),
            Err(error) => not(FAILED, error, false),
        };
    }

    // Cloud store: requires an enabled CloudConnection with dataSecurity = "content".
    let Some(conn_id) = store.cloud_connection_id else {
        return not(SKIPPED, NO_WAY_IN.to_string(), true);
    };
    if store.is_connection_off {
        return not(SKIPPED, CONNECTION_OFF.to_string(), true);
    }
    if !store.has_cloud_content {
        return not(SKIPPED, NO_WAY_IN.to_string(), true);
    }
    // By its id: people may call the store something else.
    let Some(name) = name_in_cloud(&store.kind, &store.provider_resource_id) else {
        return not(SKIPPED, NO_CLOUD_ID.to_string(), true);
    };
    let Some(clouds) = ctx.clouds.cloned() else {
        return not(FAILED, NO_CLOUDS_ON_THIS_SERVER.to_string(), false);
    };
    let (secret, previous) = ctx.secrets;
    let settings = match ConnectionSettings::from_row(
        project_id,
        conn_id,
        store.cloud_connection_provider.as_deref().unwrap_or(""),
        store.cloud_connection_config.as_ref(),
        store.cloud_connection_secrets.as_deref().unwrap_or(""),
        secret,
        previous,
    ) {
        Ok(settings) => settings,
        Err(err) => return not(FAILED, err.message, false),
    };

    match store.kind.as_str() {
        kind::AWS_S3_BUCKET => {
            let region = if store.region.trim().is_empty() {
                "us-east-1"
            } else {
                store.region.trim()
            };
            let reader = match AwsS3ObjectStoreReader::new(
                clouds,
                settings,
                name,
                region,
                &store.cloud_account_number,
            ) {
                Ok(reader) => reader,
                Err(err) => return not(FAILED, err, false),
            };
            let result = sample_object_store(
                &reader,
                &store.exclusions,
                store.previous_state.as_ref(),
                setup,
            )
            .await;
            Sampled::Read(Box::new(result))
        }
        kind::GCP_STORAGE_BUCKET => {
            let reader = match GcsObjectStoreReader::new(clouds, settings, name) {
                Ok(reader) => reader,
                Err(err) => return not(FAILED, err, false),
            };
            let result = sample_object_store(
                &reader,
                &store.exclusions,
                store.previous_state.as_ref(),
                setup,
            )
            .await;
            Sampled::Read(Box::new(result))
        }
        kind::AZURE_STORAGE_ACCOUNT => {
            let containers = match list_azure_blob_containers(&clouds, &settings, name).await {
                Ok(containers) => containers,
                Err(err) => return not(FAILED, err, false),
            };
            match sample_storage_account(
                &containers,
                &store.exclusions,
                store.previous_state.as_ref(),
                setup,
                |container| {
                    let reader = AzureBlobObjectStoreReader::new(
                        clouds.clone(),
                        settings.clone(),
                        name,
                        container,
                    )?;
                    Ok(Box::new(reader) as Box<dyn ObjectStoreReader>)
                },
            )
            .await
            {
                Ok(result) => Sampled::Read(Box::new(result)),
                Err(err) => not(FAILED, err, false),
            }
        }
        kind::GCP_BIGQUERY_DATASET => {
            let (gcp_project, dataset_id) = parse_bigquery_target(
                Some(&store.provider_resource_id),
                Some(&store.cloud_account_number),
                name,
            );
            match sample_bigquery_dataset(
                &clouds,
                &settings,
                &gcp_project,
                &dataset_id,
                &store.exclusions,
                store.previous_state.as_ref(),
                setup,
            )
            .await
            {
                Ok(result) => Sampled::Read(Box::new(result)),
                Err(err) => not(FAILED, err, false),
            }
        }
        _ => not(SKIPPED, NO_WAY_IN.to_string(), true),
    }
}

/// Samples one store's content (`scanStore`).
pub async fn scan_store(
    ctx: &ScanContext<'_>,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<ScanOutcome, String> {
    let failed = |error: sqlx::Error| error.to_string();
    let scan = ScanOf {
        project_id,
        data_store_id,
        started_at: Utc::now(),
        probe_id: None,
    };
    let is_scannable = || is_scannable_by_workers(ctx.pool, project_id, data_store_id);
    if !is_scannable().await.map_err(failed)? {
        return Ok(ScanOutcome::NotScanned);
    }
    let Some(store) = read_store(ctx, project_id, data_store_id)
        .await
        .map_err(failed)?
    else {
        return Ok(ScanOutcome::NotScanned);
    };
    let mut setup = scan_setup(ctx.pool, project_id, ctx.secrets.0, scan.started_at)
        .await
        .map_err(failed)?;
    if !ctx
        .trial_gate
        .may_use(&project_id.to_string())
        .await
        .map_err(|error| format!("Failed to read whether project {project_id} may scan: {error}"))?
    {
        let why = TrialHeldBackFeature::DataSecurityScans.held_back_message();
        let now = Utc::now();
        let next = now + Duration::hours(setup.interval_in_hours);
        record_failed_scan(ctx.service, ctx.pool, scan, SKIPPED, &why, Some(next), now).await;
        return Ok(ScanOutcome::NotRead(why));
    }
    setup.shadow_detectors =
        get_shadow_detectors_for_store(ctx.pool, project_id, data_store_id, &setup.allowed_values)
            .await;
    setup.model =
        create_server_model_context(setup.wants_model, BudgetScope::Content, ctx.env).await;
    let sampled = sample_store(ctx, project_id, &store, &setup)
        .outside()
        .await;
    // What came through a way in that was changed or closed meanwhile is not kept: the next scan
    // says what the store holds.
    let store_now = read_store(ctx, project_id, data_store_id)
        .await
        .map_err(failed)?;
    let is_way_in_the_same = store_now.is_some_and(|now| now.way_in() == store.way_in());
    if !is_way_in_the_same || !is_scannable().await.map_err(failed)? {
        return Ok(ScanOutcome::NotScanned);
    }
    let now = Utc::now();
    match sampled {
        Sampled::Read(result) => {
            let findings =
                record_content_scan(ctx.service, ctx.pool, scan, &setup, &result, now).await?;
            queue_evaluation(ctx.pool, project_id).await;
            Ok(ScanOutcome::Read {
                tables: result.objects_read,
                findings,
            })
        }
        Sampled::Not {
            status,
            why,
            is_for_later,
        } => {
            let next = is_for_later.then(|| now + Duration::hours(setup.interval_in_hours));
            record_failed_scan(ctx.service, ctx.pool, scan, status, &why, next, now).await;
            Ok(ScanOutcome::NotRead(why))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_scan_reads_plaintext_rotated_and_refuses_unreadable_connection_string() {
        let plain = "postgres://scanner:pw@db.example.com:5432/app";
        assert_eq!(
            read_self_managed_connection_string(plain, "cur", None),
            Ok(plain.to_string())
        );
        let rotated = ou_crypto::encrypt_with_salt(plain, "prev", b"scan-s01");
        assert_eq!(
            read_self_managed_connection_string(&rotated, "cur", Some("prev")),
            Ok(plain.to_string())
        );
        let wrapped = serde_json::json!({"_type": "HashedString", "value": rotated}).to_string();
        assert_eq!(
            read_self_managed_connection_string(&wrapped, "cur", Some("prev")),
            Ok(plain.to_string())
        );
        let wrong = read_self_managed_connection_string(&rotated, "wrong", None);
        assert!(
            wrong.err().is_some_and(
                |why| why.starts_with("The store's connection string could not be read:")
            )
        );
    }
}
