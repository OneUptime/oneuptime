//! Orchestrates Data Security response actions (Node's `DataSecurityResponse.ts`):
//! availability checks, target loading, provider execution, store & issue feed items,
//! `pendingResolution` stamping, and queueing a scoped `DataSecurity:ReadConnection` refresh.

use super::actions::{
    action_for_issue, actions_for_kind, is_cluster_snapshot_kind, is_response_on,
    issue_feed_markdown, store_feed_markdown, ActionAvailability, ResponseAction,
    ResponseAvailability, UnavailableReason, DATA_SECURITY_RESPONSE_FIELD_KEY,
};
use super::aws::{
    block_s3_bucket_public_access, enforce_s3_bucket_ownership, revoke_rds_snapshot_sharing,
    turn_on_dynamodb_point_in_time_recovery, turn_on_s3_bucket_versioning,
};
use super::azure::{
    block_azure_storage_public_access, require_azure_secure_transfer,
    turn_on_azure_blob_soft_delete,
};
use super::gcp::{
    block_gcs_bucket_public_access, turn_on_gcs_bucket_versioning, turn_on_gcs_uniform_access,
};
use super::ResponseOutcome;
use crate::data_security::feed::{
    write_issue_line, IssueLine, DATA_STORE_FEED, GRAY_500, GREEN_500, ORANGE_500,
};
use crate::data_security::jobs::{get_store_read_account_ids, queue_connection_read};
use crate::data_security::kinds::{kind, name_in_cloud};
use crate::data_security::resolution::resolved;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{DbError, PgService};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const NOT_FROM_A_CLOUD_MESSAGE: &str =
    "This store was not found through a cloud connection, so Data Security cannot change it.";
const PUBLIC_BY_DESIGN_MESSAGE: &str = "This store is marked public by design, so its public access is left as it is. Turn that off in the store's Settings first if it should not be public.";
const MAX_ISSUES_OF_A_STORE: i64 = 100;

fn db(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

/// Reads the distinct connected cloud account IDs for `project_id` and `provider`
/// (`DataSecurityRunner.connectedAccounts`).
pub async fn connected_accounts(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
) -> Result<Vec<String>, DbError> {
    let rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "accountId" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "provider" = $2 AND "deletedAt" IS NULL
           LIMIT 5000"#,
    )
    .bind(project_id)
    .bind(provider)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

/// Computes which response actions are available on `data_store_id` and why any are unavailable
/// (`DataSecurityResponse.getAvailability`).
pub async fn get_availability(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<ResponseAvailability, DbError> {
    let row = sqlx::query(
        r#"SELECT "kind", "cloudConnectionId", "isPublicByDesign"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;

    let Some(row) = row else {
        return Err(DbError::BadData("Data store not found.".to_string()));
    };

    let store_kind: Option<String> = row.try_get("kind").map_err(db)?;
    let cloud_connection_id: Option<Uuid> = row.try_get("cloudConnectionId").map_err(db)?;
    let is_public_by_design: bool = row
        .try_get::<Option<bool>, _>("isPublicByDesign")
        .map_err(db)?
        .unwrap_or(false);

    let actions = actions_for_kind(store_kind.as_deref());
    if actions.is_empty() {
        return Ok(ResponseAvailability {
            actions: Vec::new(),
            cloud_connection_id: None,
        });
    }

    let connection_reason = match cloud_connection_id {
        None => Some(UnavailableReason::NotThroughACloud),
        Some(conn_id) => {
            let conn = sqlx::query(
                r#"SELECT "_id", "config", "isEnabled"
                   FROM "CloudConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(conn_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(db)?;
            match conn {
                None => Some(UnavailableReason::ConnectionGone),
                Some(conn_row) => {
                    let is_enabled = conn_row
                        .try_get::<Option<bool>, _>("isEnabled")
                        .map_err(db)?
                        != Some(false);
                    let config: Option<Value> = conn_row.try_get("config").map_err(db)?;
                    let response_val = config
                        .as_ref()
                        .and_then(Value::as_object)
                        .and_then(|o| o.get(DATA_SECURITY_RESPONSE_FIELD_KEY));
                    if !is_enabled {
                        Some(UnavailableReason::ConnectionGone)
                    } else if !is_response_on(response_val) {
                        Some(UnavailableReason::ResponseOff)
                    } else {
                        None
                    }
                }
            }
        }
    };

    let availability = actions
        .into_iter()
        .map(|action| {
            let reason = if action == ResponseAction::BlockPublicAccess && is_public_by_design {
                Some(UnavailableReason::PublicByDesign)
            } else {
                connection_reason
            };
            ActionAvailability {
                action,
                is_available: reason.is_none(),
                unavailable_reason: reason,
            }
        })
        .collect();

    Ok(ResponseAvailability {
        actions: availability,
        cloud_connection_id: if connection_reason == Some(UnavailableReason::ResponseOff) {
            cloud_connection_id.map(|id| id.to_string())
        } else {
            None
        },
    })
}

struct StoreTarget {
    id: Uuid,
    name: String,
    kind: String,
    region: String,
    provider: String,
    cloud_account_number: String,
    cloud_connection_id: Uuid,
    provider_resource_id: String,
    posture: Value,
}

impl StoreTarget {
    /// What the store is called in its cloud, by its id there: people may call it something else.
    fn name_in_cloud(&self) -> Result<&str, DbError> {
        name_in_cloud(&self.kind, &self.provider_resource_id)
            .ok_or_else(|| DbError::BadData(NOT_FROM_A_CLOUD_MESSAGE.to_string()))
    }
}

struct ResponseTarget {
    store: StoreTarget,
    settings: ConnectionSettings,
}

async fn read_target(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    project_id: Uuid,
    data_store_id: Uuid,
    action: ResponseAction,
) -> Result<ResponseTarget, DbError> {
    let row = sqlx::query(
        r#"SELECT "_id", "name", "kind", "region", "provider", "cloudAccountNumber",
                  "cloudConnectionId", "providerResourceId", "posture", "isPublicByDesign"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;

    let Some(row) = row else {
        return Err(DbError::BadData("Data store not found.".to_string()));
    };

    let store_kind: String = row
        .try_get::<Option<String>, _>("kind")
        .map_err(db)?
        .unwrap_or_default();
    let is_public_by_design = row
        .try_get::<Option<bool>, _>("isPublicByDesign")
        .map_err(db)?
        .unwrap_or(false);

    if !actions_for_kind(Some(&store_kind)).contains(&action) {
        let kind_label = if store_kind.is_empty() {
            "store of this kind"
        } else {
            &store_kind
        };
        return Err(DbError::BadData(format!(
            "{} is not something Data Security can do to a {kind_label}.",
            action.as_str()
        )));
    }

    if action == ResponseAction::BlockPublicAccess && is_public_by_design {
        return Err(DbError::BadData(PUBLIC_BY_DESIGN_MESSAGE.to_string()));
    }

    let Some(conn_id) = row
        .try_get::<Option<Uuid>, _>("cloudConnectionId")
        .map_err(db)?
    else {
        return Err(DbError::BadData(NOT_FROM_A_CLOUD_MESSAGE.to_string()));
    };

    let conn_row = sqlx::query(
        r#"SELECT "_id", "provider", "config", "secrets", "isEnabled"
           FROM "CloudConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;

    let Some(conn_row) = conn_row else {
        return Err(DbError::BadData(
            "The store's cloud connection is gone or turned off.".to_string(),
        ));
    };

    let is_enabled = conn_row
        .try_get::<Option<bool>, _>("isEnabled")
        .map_err(db)?
        != Some(false);
    if !is_enabled {
        return Err(DbError::BadData(
            "The store's cloud connection is gone or turned off.".to_string(),
        ));
    }

    let config: Option<Value> = conn_row.try_get("config").map_err(db)?;
    let response_val = config
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|o| o.get(DATA_SECURITY_RESPONSE_FIELD_KEY));
    if !is_response_on(response_val) {
        return Err(DbError::BadData(
            "Turn on \"Data security response\" on the store's cloud connection and run its updated setup command: it grants the narrow write role this needs."
                .to_string(),
        ));
    }

    let conn_provider: String = conn_row
        .try_get::<Option<String>, _>("provider")
        .map_err(db)?
        .unwrap_or_default();
    let secrets_text: String = conn_row
        .try_get::<Option<String>, _>("secrets")
        .map_err(db)?
        .unwrap_or_default();
    let settings = ConnectionSettings::from_row(
        project_id,
        conn_id,
        &conn_provider,
        config.as_ref(),
        &secrets_text,
        encryption_secret,
        previous_encryption_secret,
    )
    .map_err(|e| DbError::BadData(e.message))?;

    Ok(ResponseTarget {
        store: StoreTarget {
            id: data_store_id,
            name: row
                .try_get::<Option<String>, _>("name")
                .map_err(db)?
                .unwrap_or_default(),
            kind: store_kind,
            region: row
                .try_get::<Option<String>, _>("region")
                .map_err(db)?
                .unwrap_or_default(),
            provider: row
                .try_get::<Option<String>, _>("provider")
                .map_err(db)?
                .unwrap_or_default(),
            cloud_account_number: row
                .try_get::<Option<String>, _>("cloudAccountNumber")
                .map_err(db)?
                .unwrap_or_default(),
            cloud_connection_id: conn_id,
            provider_resource_id: row
                .try_get::<Option<String>, _>("providerResourceId")
                .map_err(db)?
                .unwrap_or_default(),
            posture: row
                .try_get::<Option<Value>, _>("posture")
                .map_err(db)?
                .unwrap_or_else(|| json!({})),
        },
        settings,
    })
}

/// Result of performing a response action against the cloud provider, preserving any partial
/// changes made before a refusal so feeds, pending resolutions, and configuration refresh still run.
struct PerformResult {
    outcome: ResponseOutcome,
    refusals: Vec<String>,
    needs_refresh: bool,
}

impl PerformResult {
    fn done(outcome: ResponseOutcome) -> Self {
        let needs_refresh = outcome.changed;
        Self {
            outcome,
            refusals: Vec::new(),
            needs_refresh,
        }
    }
}

async fn perform(
    pool: &PgPool,
    clouds: &Clouds,
    project_id: Uuid,
    action: ResponseAction,
    target: &ResponseTarget,
) -> Result<PerformResult, DbError> {
    let store = &target.store;
    let region = if store.region.trim().is_empty() {
        "us-east-1"
    } else {
        store.region.trim()
    };
    let account = store.cloud_account_number.trim();
    match action {
        ResponseAction::BlockPublicAccess => {
            let outcome = match store.kind.as_str() {
                kind::AWS_S3_BUCKET => {
                    block_s3_bucket_public_access(
                        clouds,
                        &target.settings,
                        store.name_in_cloud()?,
                        region,
                        account,
                    )
                    .await?
                }
                kind::AZURE_STORAGE_ACCOUNT => {
                    block_azure_storage_public_access(
                        clouds,
                        &target.settings,
                        &store.provider_resource_id,
                    )
                    .await?
                }
                _ => {
                    block_gcs_bucket_public_access(clouds, &target.settings, store.name_in_cloud()?)
                        .await?
                }
            };
            Ok(PerformResult::done(outcome))
        }
        ResponseAction::RevokeSharing => revoke_sharing(pool, clouds, project_id, target).await,
        ResponseAction::TurnOnVersioning => {
            let bucket = store.name_in_cloud()?;
            let outcome = if store.kind == kind::GCP_STORAGE_BUCKET {
                turn_on_gcs_bucket_versioning(clouds, &target.settings, bucket).await?
            } else {
                turn_on_s3_bucket_versioning(clouds, &target.settings, bucket, region, account)
                    .await?
            };
            Ok(PerformResult::done(outcome))
        }
        ResponseAction::TurnOnSoftDelete => Ok(PerformResult::done(
            turn_on_azure_blob_soft_delete(clouds, &target.settings, &store.provider_resource_id)
                .await?,
        )),
        ResponseAction::TurnOffObjectAcls => {
            let bucket = store.name_in_cloud()?;
            Ok(PerformResult::done(
                enforce_s3_bucket_ownership(clouds, &target.settings, bucket, region, account)
                    .await?,
            ))
        }
        ResponseAction::TurnOnUniformAccess => Ok(PerformResult::done(
            turn_on_gcs_uniform_access(clouds, &target.settings, store.name_in_cloud()?).await?,
        )),
        ResponseAction::RequireSecureTransfer => Ok(PerformResult::done(
            require_azure_secure_transfer(clouds, &target.settings, &store.provider_resource_id)
                .await?,
        )),
        ResponseAction::TurnOnPointInTimeRecovery => Ok(PerformResult::done(
            turn_on_dynamodb_point_in_time_recovery(
                clouds,
                &target.settings,
                store.name_in_cloud()?,
                region,
                (!account.is_empty()).then_some(account),
            )
            .await?,
        )),
    }
}

async fn revoke_sharing(
    pool: &PgPool,
    clouds: &Clouds,
    project_id: Uuid,
    target: &ResponseTarget,
) -> Result<PerformResult, DbError> {
    let store = &target.store;
    let connected = connected_accounts(pool, project_id, "aws").await?;
    let snapshots: Vec<(String, bool)> = if store.kind == kind::AWS_RDS_SNAPSHOT {
        vec![(
            store.name_in_cloud()?.to_string(),
            store.provider_resource_id.contains(":cluster-snapshot:"),
        )]
    } else {
        let is_cluster = is_cluster_snapshot_kind(Some(&store.kind));
        store
            .posture
            .get("sharedSnapshotIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|id| (id.to_string(), is_cluster))
            .collect()
    };

    if snapshots.is_empty() {
        let name = if store.name.is_empty() {
            "this store"
        } else {
            &store.name
        };
        let is_unread = ["snapshotPublic", "snapshotSharedWith"]
            .iter()
            .any(|fact| store.posture.get(fact).is_some_and(Value::is_null));
        return Ok(PerformResult::done(ResponseOutcome {
            changed: false,
            summary: if is_unread {
                format!("OneUptime could not read which snapshots of {name} are shared when it last read its configuration; nothing changed.")
            } else {
                format!("No manual snapshot of {name} was shared when its configuration was last read; nothing changed.")
            },
        }));
    }

    let region = if store.region.trim().is_empty() {
        "us-east-1"
    } else {
        store.region.trim()
    };
    let account = (!store.cloud_account_number.trim().is_empty())
        .then_some(store.cloud_account_number.trim());

    let mut changed = false;
    let mut needs_refresh = false;
    let mut summaries: Vec<String> = Vec::new();
    let mut refusals: Vec<String> = Vec::new();
    for (snapshot_id, is_cluster) in snapshots {
        match revoke_rds_snapshot_sharing(
            clouds,
            &target.settings,
            region,
            &snapshot_id,
            is_cluster,
            &connected,
            account,
        )
        .await
        {
            Ok(outcome) => {
                if outcome.summary.contains("was not found in AWS") {
                    needs_refresh = true;
                }
                changed = changed || outcome.changed;
                summaries.push(outcome.summary);
            }
            Err(err) => {
                refusals.push(err.to_string());
            }
        }
    }

    if !refusals.is_empty() {
        summaries.extend(refusals.iter().cloned());
    }
    Ok(PerformResult {
        outcome: ResponseOutcome {
            changed,
            summary: summaries.join(" "),
        },
        refusals,
        needs_refresh: needs_refresh || changed,
    })
}

/// Stamps `pendingResolution` on open issues of `store_id` fixed by `action`
/// (`DataSecurityResponse.markIssuesFixedFromHere`). Best-effort: logs and continues on DB error.
pub async fn mark_issues_fixed_from_here(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    store_kind: &str,
    action: ResponseAction,
    user_id: Option<&str>,
    now: DateTime<Utc>,
) {
    let rows = match sqlx::query(
        r#"SELECT "_id", "checkId" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "status" = 'Open' AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(MAX_ISSUES_OF_A_STORE)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                "DataSecurity: could not note on store {store_id}'s issues that {} fixed them from here: {err}",
                action.as_str()
            );
            return;
        }
    };

    let mut pending = serde_json::Map::new();
    pending.insert("resolution".to_string(), json!(resolved::FIXED_FROM_HERE));
    pending.insert("responseAction".to_string(), json!(action.as_str()));
    pending.insert(
        "at".to_string(),
        json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    if let Some(uid) = user_id.filter(|u| !u.is_empty()) {
        pending.insert("userId".to_string(), json!(uid));
    }
    let pending_value = Value::Object(pending);

    for row in rows {
        let Ok(issue_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let check_id = row.try_get::<Option<String>, _>("checkId").ok().flatten();
        if action_for_issue(check_id.as_deref(), Some(store_kind)) != Some(action) {
            continue;
        }
        if let Err(err) = sqlx::query(
            r#"UPDATE "DataSecurityIssue" SET "pendingResolution" = $2, "updatedAt" = now() WHERE "_id" = $1"#,
        )
        .bind(issue_id)
        .bind(&pending_value)
        .execute(pool)
        .await
        {
            tracing::error!(
                "DataSecurity: could not stamp pendingResolution on issue {issue_id}: {err}"
            );
        }
    }
}

/// Inputs for running a cloud response action (`DataSecurityResponse.run`).
#[derive(Debug)]
pub struct RunResponseInput<'a> {
    /// Database pool.
    pub pool: &'a PgPool,
    /// PgService for writing feed rows with full hooks/timestamps.
    pub service: &'a PgService,
    /// Cloud HTTP client and endpoint configuration.
    pub clouds: &'a Clouds,
    /// Primary encryption secret for decrypting `CloudConnection.secrets`.
    pub encryption_secret: &'a str,
    /// Optional previous encryption secret during rotation.
    pub previous_encryption_secret: Option<&'a str>,
    /// Project owning the store.
    pub project_id: Uuid,
    /// Store to harden/contain.
    pub data_store_id: Uuid,
    /// Action to perform.
    pub action: ResponseAction,
    /// Acting user ID (if run interactively by a human).
    pub user_id: Option<&'a str>,
    /// Issue ID (if run from an issue page) whose timeline will record the action.
    pub data_security_issue_id: Option<Uuid>,
    /// Current timestamp.
    pub now: DateTime<Utc>,
}

/// Runs a Data Security response action end-to-end (`DataSecurityResponse.run`).
pub async fn run(input: RunResponseInput<'_>) -> Result<ResponseOutcome, DbError> {
    let target = read_target(
        input.pool,
        input.encryption_secret,
        input.previous_encryption_secret,
        input.project_id,
        input.data_store_id,
        input.action,
    )
    .await?;

    let performed = perform(
        input.pool,
        input.clouds,
        input.project_id,
        input.action,
        &target,
    )
    .await?;

    let outcome = performed.outcome;
    let has_refusals = !performed.refusals.is_empty();
    let should_record = !has_refusals || outcome.changed || performed.needs_refresh;

    if should_record {
        let color = if has_refusals {
            ORANGE_500
        } else if outcome.changed {
            GREEN_500
        } else {
            GRAY_500
        };

        create_feed_item(
            input.service,
            DATA_STORE_FEED,
            FeedItem {
                record_id: input.data_store_id.to_string(),
                project_id: input.project_id.to_string(),
                event_type: "ResponseActionTaken".to_string(),
                feed_info_in_markdown: store_feed_markdown(input.action, &outcome).to_string(),
                display_color: Some(color.to_string()),
                user_id: input.user_id.map(str::to_string),
                ..FeedItem::default()
            },
        )
        .await;

        if let Some(issue_id) = input.data_security_issue_id {
            let issue_md = issue_feed_markdown(input.action, &outcome).to_string();
            write_issue_line(
                input.service,
                input.project_id,
                issue_id,
                IssueLine {
                    event_type: "ResponseActionTaken",
                    color,
                    markdown: &issue_md,
                },
                input.user_id,
            )
            .await;
        }
    }

    if outcome.changed {
        mark_issues_fixed_from_here(
            input.pool,
            input.project_id,
            target.store.id,
            &target.store.kind,
            input.action,
            input.user_id,
            input.now,
        )
        .await;
    }

    if outcome.changed || performed.needs_refresh {
        let scoped_accounts = get_store_read_account_ids(&[(
            Some(target.store.provider.as_str()),
            Some(target.store.cloud_account_number.as_str()),
        )]);
        queue_connection_read(
            input.pool,
            input.project_id,
            target.store.cloud_connection_id,
            scoped_accounts.as_deref(),
        )
        .await;
    }

    if has_refusals {
        return Err(DbError::BadData(performed.refusals.join(" ")));
    }

    Ok(outcome)
}
