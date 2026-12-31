//! PostgreSQL/ClickHouse-backed Enterprise Governance & AdminHealth HTTP routers.

use super::store_and_export::{
    AuditExportItem, CustomChannelSendRequest, AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE,
};
use super::*;
use crate::audit_export::{audit_export_version, decrypt_json_secrets, AuditExportRecord};
use crate::caller::{thrown, with_callers, Caller, EeAuth, Session, NOT_YOUR_PROJECTS_DATA};
use crate::governance::{
    license_required_response, refused_value, stealth_not_found, ValidatedBrandingImage,
    BRANDING_IMAGE_CSP, HELP_LINKS_NEED_A_PERSON,
};
use crate::help_and_support::{
    apply_help_item_change, apply_white_label_update, image_extension,
    read_help_and_support_settings, read_help_item_change, to_help_and_support_json,
    to_white_label_settings_response, BrandingImageKind, HELP_AND_SUPPORT_LINKS_ITEMS,
};
use crate::license::{EnterpriseFeature, LicenseProvider};
use crate::session_length::parse_session_length_preview;
use crate::{admin_health, admin_health_clickhouse, admin_query_console};
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::table_permission::{assert_can_operate_on_table, ModelPermissions};
use ou_db_pg::DatabaseRequestType;
use ou_model_hooks::audit_log_export::{
    read_record_version, ExportSettings, NEWEST_RECORD_VERSION,
};
use ou_notifications::custom_channel::CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE;
use ou_security::ClusterKeyAuthorization;
use serde_json::{Map, Value};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Shared PostgreSQL/ClickHouse-backed state for all Enterprise Governance & AdminHealth routers.
pub struct PgGovernanceApiState {
    /// Whether SaaS billing mode is enabled.
    pub is_billing_enabled: bool,
    /// Enterprise license provider.
    pub license: Arc<LicenseProvider>,
    /// The check of the installation's cluster key, behind which the custom channels' send
    /// route stands.
    pub cluster_key: Arc<ClusterKeyAuthorization>,
    /// PostgreSQL/ClickHouse governance store.
    pub store: Arc<PgGovernanceStore>,
}

impl fmt::Debug for PgGovernanceApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgGovernanceApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl PgGovernanceApiState {
    /// Whether `feature` is active for runtime reads (`IS_BILLING_ENABLED=true`
    /// bypasses offline self-hosted Ed25519 license tokens on OneUptime Cloud).
    pub(crate) async fn is_feature_active(
        &self,
        feature: EnterpriseFeature,
        now: DateTime<Utc>,
    ) -> bool {
        self.is_billing_enabled || self.license.is_feature_active(feature, now).await
    }

    /// Whether `feature` can be configured or used fail-closed (`IS_BILLING_ENABLED=true`
    /// bypasses offline self-hosted Ed25519 license tokens on OneUptime Cloud).
    pub(crate) async fn can_configure_feature(
        &self,
        feature: EnterpriseFeature,
        now: DateTime<Utc>,
    ) -> bool {
        self.is_billing_enabled || self.license.can_configure_feature(feature, now).await
    }
}

/// Builds the PostgreSQL-backed WhiteLabel router (`/branding/*`).
pub fn build_pg_white_label_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/branding/settings",
            get(pg_branding_get_settings).put(pg_branding_put_settings),
        )
        .route("/branding/logo", get(pg_branding_get_logo))
        .route("/branding/dark-logo", get(pg_branding_get_dark_logo))
        .route("/branding/favicon", get(pg_branding_get_favicon))
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL/ClickHouse-backed AuditLogExport router (`/audit-log-export/*`).
pub fn build_pg_audit_export_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/audit-log-export/test", post(pg_audit_export_project_test))
        .route(
            "/audit-log-export/entries-lost-at",
            post(pg_audit_export_project_lost_at),
        )
        .route(
            "/audit-log-export/instance/test",
            post(pg_audit_export_instance_test),
        )
        .route(
            "/audit-log-export/instance/entries-lost-at",
            post(pg_audit_export_instance_lost_at),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed TeamCompliance router (`/team/compliance-status/{team_id}`).
pub fn build_pg_team_compliance_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/team/compliance-status/{team_id}",
            get(pg_team_compliance_status),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed SessionLength preview router (`/session-length/preview`).
pub fn build_pg_session_length_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/session-length/preview", post(pg_session_length_preview))
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed HelpAndSupport router (`/global-config/help-and-support*`).
pub fn build_pg_help_and_support_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/global-config/help-and-support/links",
            get(pg_help_and_support_links),
        )
        .route(
            "/global-config/help-and-support",
            get(pg_help_and_support_get).post(pg_help_and_support_post),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// The page of a custom notification channel, which OneUptime's own services alone ask for:
/// a Node server that still runs while the installation is updated sends its pages here.
pub fn build_pg_custom_channel_router(state: Arc<PgGovernanceApiState>) -> Router {
    let send = Router::new().route(
        "/notification/custom-channel/send",
        post(pg_custom_channel_send),
    );
    state.cluster_key.guard(send).with_state(state)
}

/// Builds the live PostgreSQL/ClickHouse/Valkey-backed AdminHealth router
/// (mounted under `/api/admin/health`).
pub fn build_pg_admin_health_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/overview", get(pg_admin_health_overview))
        .route("/queues", get(pg_admin_health_queues))
        .route("/redis", get(pg_admin_health_redis))
        .route(
            "/queues/{queue_name}/failed-jobs",
            get(pg_admin_health_failed_jobs),
        )
        .route("/clickhouse-cluster", get(pg_admin_health_ch_cluster))
        .route(
            "/clickhouse-telemetry-ingestion",
            get(pg_admin_health_ch_ingestion),
        )
        .route(
            "/clickhouse-telemetry-ingestion-by-project",
            get(pg_admin_health_ch_ingestion_by_project),
        )
        .route("/postgres-cluster", get(pg_admin_health_pg_cluster))
        .route("/postgres-activity", get(pg_admin_health_pg_activity))
        .route("/query/{engine}", post(pg_admin_health_query))
        .with_state(state);
    with_callers(router, auth)
}

pub(crate) fn gov_db_error(err: impl fmt::Display) -> Response {
    tracing::error!(%err, "Governance PostgreSQL query failed");
    thrown(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Database error while processing governance request",
    )
}

/// The answer to settings that could not be saved. The row they are kept in is made when the
/// server is first set up, so for a moment there is none.
fn settings_not_saved(error: sqlx::Error) -> Response {
    if matches!(error, sqlx::Error::RowNotFound) {
        return thrown(
            StatusCode::BAD_REQUEST,
            "The settings could not be saved because this installation is still being set up. Try again in a minute.",
        );
    }
    gov_db_error(error)
}

async fn pg_stealth_branding_allowed(state: &PgGovernanceApiState) -> bool {
    state
        .license
        .is_white_label_allowed(state.is_billing_enabled, Utc::now())
        .await
}

async fn pg_branding_get_settings(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !pg_stealth_branding_allowed(&state).await {
        return Ok(stealth_not_found());
    }
    caller.master_admin().await?;
    let cfg = state.store.load_branding().await.map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(to_white_label_settings_response(&cfg))).into_response())
}

async fn pg_branding_put_settings(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: axum::body::Bytes,
) -> Result<Response, Response> {
    if !pg_stealth_branding_allowed(&state).await {
        return Ok(stealth_not_found());
    }
    caller.master_admin().await?;
    let current = state.store.load_branding().await.map_err(gov_db_error)?;
    let validated = match apply_white_label_update(&current, &raw_body, Utc::now()) {
        Ok(next) => next,
        Err(msg) => return Ok(thrown(StatusCode::BAD_REQUEST, &msg)),
    };
    state
        .store
        .save_branding(&validated)
        .await
        .map_err(settings_not_saved)?;
    Ok((
        StatusCode::OK,
        Json(to_white_label_settings_response(&validated)),
    )
        .into_response())
}

async fn pg_serve_branding_image(
    state: &PgGovernanceApiState,
    selector: fn(&ShownBranding) -> Option<&ValidatedBrandingImage>,
    kind: BrandingImageKind,
) -> Response {
    if !pg_stealth_branding_allowed(state).await {
        return stealth_not_found();
    }
    let branding = state.store.branding().await;
    let Some(img) = branding.as_deref().and_then(selector) else {
        return stealth_not_found();
    };
    let filename = format!("{}.{}", kind.file_stem(), image_extension(img.kind));
    let disposition = format!(
        "{}; filename=\"{filename}\"",
        img.kind.content_disposition()
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(img.kind.mime_type()),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(BRANDING_IMAGE_CSP),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    headers.extend(
        HeaderValue::from_str(&disposition)
            .ok()
            .map(|val| (header::CONTENT_DISPOSITION, val)),
    );
    (StatusCode::OK, headers, img.bytes.clone()).into_response()
}

async fn pg_branding_get_logo(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(&state, |b| b.logo.as_ref(), BrandingImageKind::Logo).await
}

async fn pg_branding_get_dark_logo(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(
        &state,
        |b| b.dark_logo.as_ref(),
        BrandingImageKind::DarkLogo,
    )
    .await
}

async fn pg_branding_get_favicon(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(&state, |b| b.favicon.as_ref(), BrandingImageKind::Favicon).await
}

/// Who may configure, test, or inspect a project's audit log export (`AuditLogExport.ts`).
const AUDIT_LOG_EXPORT_ADMIN_PERMISSIONS: &[&str] = &["ProjectOwner", "ProjectAdmin"];

/// The settings that say where an export is written to, each with what it is where it is left
/// out: the form fills that in. A test of another place is not sent the stored credentials, or
/// a caller could have them brought to any address (#16527).
const AUDIT_EXPORT_TARGET: [(&str, &str); 10] = [
    ("url", ""),
    ("endpoint", ""),
    ("bucket", ""),
    ("region", "us-east-1"),
    ("accountName", ""),
    ("container", ""),
    ("cloud", "public"),
    ("host", ""),
    ("port", ""),
    ("protocol", "tls"),
];

fn is_same_export_target(stored: &Value, tested: &Value) -> bool {
    AUDIT_EXPORT_TARGET.iter().all(|(key, default)| {
        let target_of = |config: &Value| {
            let target = match config.get(key) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(text)) => text.trim().to_string(),
                Some(value) => value.to_string(),
            };
            match target.is_empty() {
                true => (*default).to_string(),
                false => target,
            }
        };
        target_of(stored) == target_of(tested)
    })
}

async fn assert_audit_export_project_access(
    state: &PgGovernanceApiState,
    session: &Session,
    project_id: Uuid,
    require_write: bool,
) -> Result<(), Response> {
    if session.is_master_admin() {
        return Ok(());
    }
    if require_write && session.props().is_read_only_credential {
        return Err(thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            ou_db_pg::READ_ONLY_CREDENTIAL_MESSAGE,
        ));
    }
    if !session.holds_any_of(AUDIT_LOG_EXPORT_ADMIN_PERMISSIONS) {
        return Err(thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to manage audit log exports in this project.",
        ));
    }
    if state.is_billing_enabled {
        if session.props().is_subscription_unpaid {
            return Err(thrown(
                StatusCode::PAYMENT_REQUIRED,
                "Your project subscription is unpaid. Please update your billing details.",
            ));
        }
        if require_write {
            let plan: Option<Option<String>> = sqlx::query_scalar(
                r#"SELECT "planName" FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_optional(&state.store.pool)
            .await
            .map_err(gov_db_error)?;
            if plan.flatten().as_deref() != Some("Enterprise") {
                return Err(thrown(
                    StatusCode::PAYMENT_REQUIRED,
                    AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE,
                ));
            }
        }
    }
    Ok(())
}

/// Tests the export a form holds, which may not be saved yet: with what a save would store, so
/// that what works here works once it is saved.
async fn run_audit_export_test_request(
    state: &PgGovernanceApiState,
    caller: &Caller,
    scope_project_id: Option<Uuid>,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let mut body: Map<String, Value> = if raw_body.is_empty() {
        Map::new()
    } else {
        let body: Value = serde_json::from_slice(raw_body)
            .map_err(|_| thrown(StatusCode::BAD_REQUEST, "Invalid JSON body"))?;
        body.as_object().cloned().unwrap_or_default()
    };
    body.retain(|_, value| !value.is_null());
    let refused = |refusal: DbError| caller.thrown_error(&refusal);
    let picked_version = body
        .get("schemaVersion")
        .map(read_record_version)
        .transpose()
        .map_err(refused)?;
    let export_id = body
        .get("exportId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok());
    let (dest_type, settings, version) = if let Some(export_id) = export_id {
        type StoredExport = (Option<Uuid>, String, Option<Value>, Option<String>, i32);
        let stored: Option<StoredExport> = sqlx::query_as(
            r#"SELECT "projectId", "destinationType", config, secrets, "schemaVersion"
               FROM "AuditLogExport"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(export_id)
        .fetch_optional(&state.store.pool)
        .await
        .map_err(gov_db_error)?;
        let Some((row_pid, row_type, row_cfg, row_sec, row_ver)) = stored else {
            return Ok(thrown(
                StatusCode::BAD_REQUEST,
                "Audit log export not found",
            ));
        };
        if row_pid != scope_project_id {
            return Ok(thrown(
                StatusCode::UNPROCESSABLE_ENTITY,
                NOT_YOUR_PROJECTS_DATA,
            ));
        }
        let row_cfg = row_cfg.unwrap_or_default();
        let is_same_target = body
            .get("config")
            .is_none_or(|config| is_same_export_target(&row_cfg, config));
        let row_sec = if is_same_target {
            let (secret, previous) = state.store.encryption_secrets();
            decrypt_json_secrets(row_sec.as_deref(), &secret, previous.as_deref())
                .map_err(bad_request_str)?
        } else {
            Map::new()
        };
        let stored = Map::from_iter([
            ("destinationType".to_string(), Value::from(row_type.clone())),
            ("config".to_string(), row_cfg),
            ("secrets".to_string(), Value::Object(row_sec)),
        ]);
        let version = audit_export_version(i64::from(row_ver));
        let settings = ExportSettings::of_changed(&stored, &body);
        (row_type, settings.map_err(refused)?, version)
    } else {
        let settings = ExportSettings::of_new(&body).map_err(refused)?;
        let dest_type = body.get("destinationType").and_then(Value::as_str);
        let dest_type = dest_type.unwrap_or_default().to_string();
        (dest_type, settings, NEWEST_RECORD_VERSION)
    };

    let version = picked_version.unwrap_or(version);
    let record = AuditExportRecord::of_test(scope_project_id, version, Utc::now());
    let destination = state.store.audit_export_destination(
        &dest_type,
        &settings.config,
        &settings.secrets,
        scope_project_id.is_none(),
    );
    let answer = match destination.deliver(&[record], true).await {
        Ok(receipt) => serde_json::json!({
            "ok": true,
            "isSuccessful": true,
            "message": destination.told_of_test(&receipt),
            "location": receipt.location,
        }),
        Err(err) => serde_json::json!({
            "ok": false,
            "isSuccessful": false,
            "message": err.message,
            "error": err.message,
        }),
    };
    Ok(Json(answer).into_response())
}

pub(super) fn parse_project_uuid(raw: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(raw).map_err(|_| thrown(StatusCode::BAD_REQUEST, "Invalid project ID"))
}

async fn pg_audit_export_project_test(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Result<Response, Response> {
    let session = caller.signed_in().await?;
    let project_id_str = session.assert_authenticated_project_member()?;
    let project_id = parse_project_uuid(project_id_str)?;
    assert_audit_export_project_access(&state, &session, project_id, true).await?;
    if !state
        .can_configure_feature(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    run_audit_export_test_request(&state, &caller, Some(project_id), &raw_body).await
}

fn parse_export_id(raw_body: &[u8]) -> Result<Uuid, Response> {
    let body = serde_json::from_slice::<Value>(raw_body)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    body.get("exportId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.len() == 36)
        .and_then(|s| Uuid::try_parse(s).ok())
        .ok_or_else(|| thrown(StatusCode::BAD_REQUEST, "A valid export ID is required."))
}

async fn entries_lost_at_response(
    state: &PgGovernanceApiState,
    item: &AuditExportItem,
) -> Result<Response, Response> {
    let now = Utc::now();
    let entries_lost_at = if item.is_enabled && item.failing_since.is_some() {
        state
            .store
            .find_soonest_unsent_retention_date(item, now)
            .await
            .map_err(|err| {
                tracing::error!(%err, "Audit log entries-lost-at query failed");
                thrown(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Database error while processing governance request",
                )
            })?
    } else {
        None
    };
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "entriesLostAt": entries_lost_at.map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "readAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
        })),
    )
        .into_response())
}

async fn pg_audit_export_project_lost_at(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Result<Response, Response> {
    let session = caller.signed_in().await?;
    let project_id_str = session.assert_authenticated_project_member()?;
    let project_id = parse_project_uuid(project_id_str)?;
    assert_audit_export_project_access(&state, &session, project_id, false).await?;
    if !state
        .is_feature_active(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let export_id = parse_export_id(&raw_body)?;
    let item = state
        .store
        .load_audit_export(export_id)
        .await
        .map_err(gov_db_error)?;
    let Some(item) = item.filter(|it| it.project_id == Some(project_id)) else {
        return Ok(thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            NOT_YOUR_PROJECTS_DATA,
        ));
    };
    entries_lost_at_response(&state, &item).await
}

async fn pg_audit_export_instance_test(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    if !state
        .can_configure_feature(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    run_audit_export_test_request(&state, &caller, None, &raw_body).await
}

async fn pg_audit_export_instance_lost_at(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    if !state
        .is_feature_active(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let export_id = parse_export_id(&raw_body)?;
    let item = state
        .store
        .load_audit_export(export_id)
        .await
        .map_err(gov_db_error)?;
    let Some(item) = item.filter(|it| it.project_id.is_none()) else {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "The export no longer exists.",
        ));
    };
    entries_lost_at_response(&state, &item).await
}

const TEAM_COMPLIANCE_SETTING_PERMISSIONS: ModelPermissions =
    ModelPermissions::from_ir(ou_schema_ir::table_permissions::TEAM_COMPLIANCE_SETTING);

async fn pg_team_compliance_status(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(team_id_raw): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    let session = caller.session().await?;
    let caller_project_id = session.assert_authenticated_project_member()?;
    assert_can_operate_on_table(
        &TEAM_COMPLIANCE_SETTING_PERMISSIONS,
        session.props(),
        DatabaseRequestType::Read,
        "You do not have permission to read team compliance settings.",
    )
    .map_err(|err| thrown(StatusCode::UNPROCESSABLE_ENTITY, &err.to_string()))?;
    let Some(team_id) = Uuid::try_parse(&team_id_raw)
        .ok()
        .filter(|_| team_id_raw.len() == 36)
    else {
        let refused = refused_value(&team_id_raw);
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            &format!("Invalid ID format: \"{refused}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."),
        ));
    };
    let project_id = Uuid::parse_str(caller_project_id).unwrap_or_default();
    let custom_channels_active = state
        .is_feature_active(EnterpriseFeature::CustomNotificationChannels, Utc::now())
        .await;
    let Some(status) = state
        .store
        .evaluate_team_compliance(team_id, project_id, custom_channels_active)
        .await
        .map_err(gov_db_error)?
    else {
        return Ok(thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            NOT_YOUR_PROJECTS_DATA,
        ));
    };
    Ok((StatusCode::OK, Json(status)).into_response())
}

async fn pg_session_length_preview(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Result<Response, Response> {
    let (caller_id, caller_session_id) = caller.master_admin_with_session().await?;
    if !state
        .can_configure_feature(EnterpriseFeature::SessionLength, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let lengths = parse_session_length_preview(&raw_body)
        .map_err(|problem| thrown(StatusCode::BAD_REQUEST, problem))?;
    let session_uuid = caller_session_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    let user_uuid = Uuid::parse_str(&caller_id).ok();
    let (people_signed_out, includes_you) = state
        .store
        .preview_session_length_with_lengths(&lengths, session_uuid, user_uuid)
        .await
        .map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "peopleSignedOut": people_signed_out,
            "includesYou": includes_you
        })),
    )
        .into_response())
}

async fn pg_is_product_renamed(state: &PgGovernanceApiState) -> bool {
    if !pg_stealth_branding_allowed(state).await {
        return false;
    }
    let branding = state.store.branding().await;
    branding.is_some_and(|branding| branding.product_branding().is_renamed())
}

async fn pg_help_and_support_links(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    let session = caller.session().await?;
    session.assert_authenticated_user(HELP_LINKS_NEED_A_PERSON)?;
    if !state
        .is_feature_active(EnterpriseFeature::HelpAndSupport, Utc::now())
        .await
    {
        return Ok((StatusCode::OK, Json(serde_json::json!({}))).into_response());
    }
    let stored = state.store.load_help_and_support().await;
    let cfg = read_help_and_support_settings(stored.as_ref());
    Ok((
        StatusCode::OK,
        Json(to_help_and_support_json(
            &cfg,
            &HELP_AND_SUPPORT_LINKS_ITEMS,
        )),
    )
        .into_response())
}

async fn pg_help_and_support_get(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin_or_master_api_key().await?;
    let is_renamed = pg_is_product_renamed(&state).await;
    let answer = state
        .store
        .build_help_and_support_answer(state.is_billing_enabled, is_renamed)
        .await
        .map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

async fn pg_help_and_support_post(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    caller.master_admin().await?;
    if !state
        .can_configure_feature(EnterpriseFeature::HelpAndSupport, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let change = match read_help_item_change(&body) {
        Ok(change) => change,
        Err(problem) => return Ok(thrown(StatusCode::BAD_REQUEST, problem)),
    };
    let stored = state
        .store
        .load_help_and_support_fresh()
        .await
        .map_err(gov_db_error)?;
    let merged = apply_help_item_change(stored.as_ref(), &change);
    state
        .store
        .save_help_and_support(&merged)
        .await
        .map_err(settings_not_saved)?;
    let is_renamed = pg_is_product_renamed(&state).await;
    let answer = state
        .store
        .build_help_and_support_answer(state.is_billing_enabled, is_renamed)
        .await
        .map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

fn bad_request_str(msg: String) -> Response {
    thrown(StatusCode::BAD_REQUEST, &msg)
}

async fn pg_custom_channel_send(
    State(state): State<Arc<PgGovernanceApiState>>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    let Some(channel_id) = body["customNotificationChannelId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    else {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "`customNotificationChannelId` is required",
        ));
    };
    let Some(event_type) = body["eventType"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "`eventType` is required"));
    };
    let is_test = body["isTest"].as_bool().unwrap_or(false);
    let user_on_call_log_timeline_id = body["userOnCallLogTimelineId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let now = Utc::now();
    if !state
        .is_feature_active(EnterpriseFeature::CustomNotificationChannels, now)
        .await
    {
        state
            .store
            .record_custom_channel_timeline(
                user_on_call_log_timeline_id,
                false,
                CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE,
            )
            .await
            .map_err(gov_db_error)?;
        return Ok((
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": false,
                "statusCode": null,
                "message": CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE,
            })),
        )
            .into_response());
    }
    let payload = body
        .get("payload")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let (delivered, status_code, message) = state
        .store
        .dispatch_custom_channel(&CustomChannelSendRequest {
            channel_id,
            event_type,
            payload: &payload,
            is_test,
            user_on_call_log_timeline_id,
            now,
        })
        .await
        .map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": delivered,
            "statusCode": status_code,
            "message": message,
        })),
    )
        .into_response())
}

async fn pg_require_admin_health(
    state: &PgGovernanceApiState,
    caller: &Caller,
) -> Result<(), Response> {
    caller.master_admin_or_master_api_key().await?;
    pg_require_instance_health(state).await
}

async fn pg_require_instance_health(state: &PgGovernanceApiState) -> Result<(), Response> {
    if !state
        .can_configure_feature(EnterpriseFeature::InstanceHealth, Utc::now())
        .await
    {
        return Err(license_required_response());
    }
    Ok(())
}

/// `GET /overview` (`getHealthSummary`): PostgreSQL, ClickHouse and Valkey
/// as they answer, and the background queues rolled up.
async fn pg_admin_health_overview(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let store = &state.store;
    let (postgres, clickhouse, valkey, queues) = tokio::join!(
        admin_health::postgres_stats(&store.pool),
        admin_health_clickhouse::clickhouse_connected(&store.clickhouse),
        admin_health::valkey_stats(store.valkey()),
        admin_health::queue_stats(&store.pool, Utc::now()),
    );
    let summary = admin_health::health_summary(&postgres, clickhouse, &valkey, &queues);
    Ok(Json(serde_json::json!({ "summary": summary })).into_response())
}

/// `GET /queues` (`getQueueStats`): every queue's jobs, workers and failures.
async fn pg_admin_health_queues(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let queues = admin_health::queue_stats(&state.store.pool, Utc::now()).await;
    Ok(Json(serde_json::json!({ "queues": queues })).into_response())
}

/// `GET /redis` (`getRedisStats`): Valkey's memory, clients and persistence.
async fn pg_admin_health_redis(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    Ok(Json(admin_health::valkey_stats(state.store.valkey()).await).into_response())
}

/// `GET /queues/{queue}/failed-jobs`: one queue's counts and its latest jobs
/// that ran out of attempts; an error when they cannot be read.
async fn pg_admin_health_failed_jobs(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(queue_name): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let Some(queue) = admin_health::known_queue(&queue_name) else {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!("Unknown queue: {queue_name}"),
        ));
    };
    let pool = &state.store.pool;
    let counts = admin_health::read_queue_counts(pool, &[queue])
        .await
        .map_err(gov_db_error)?;
    let failed_jobs = admin_health::failed_jobs_for_queue(pool, queue)
        .await
        .map_err(gov_db_error)?;
    let stats = counts.get(queue).copied().unwrap_or_default().to_json();
    Ok(Json(serde_json::json!({
        "name": queue,
        "stats": stats,
        "failedJobs": failed_jobs,
    }))
    .into_response())
}

/// `GET /clickhouse-cluster`: `{ connected, ...clusterHealth }`.
async fn pg_admin_health_ch_cluster(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let store = &state.store;
    let health = admin_health_clickhouse::clickhouse_cluster_health(
        &store.clickhouse,
        &store.clickhouse_cluster_name(),
        store.clickhouse.database(),
    )
    .await;
    Ok(Json(health).into_response())
}

/// `GET /clickhouse-telemetry-ingestion`: each signal's rows and size.
async fn pg_admin_health_ch_ingestion(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let store = &state.store;
    let ingestion = admin_health_clickhouse::telemetry_ingestion_by_signal(
        &store.clickhouse,
        &store.clickhouse_cluster_name(),
        store.clickhouse.database(),
    )
    .await;
    Ok(Json(ingestion).into_response())
}

/// `GET /clickhouse-telemetry-ingestion-by-project`: each project's rows per signal.
async fn pg_admin_health_ch_ingestion_by_project(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let store = &state.store;
    let ingestion = admin_health_clickhouse::telemetry_ingestion_by_project(
        &store.clickhouse,
        &store.pool,
        store.clickhouse.database(),
    )
    .await;
    Ok(Json(ingestion).into_response())
}

/// `GET /postgres-cluster` (`getPostgresClusterHealth`).
async fn pg_admin_health_pg_cluster(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    Ok(Json(admin_health::postgres_cluster_health(&state.store.pool).await).into_response())
}

/// `GET /postgres-activity` (`HealthDashboards.ts`): JWT-only master admin
/// (no static master API key) because it returns live statement text.
async fn pg_admin_health_pg_activity(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin().await?;
    pg_require_instance_health(&state).await?;
    let snap = state.store.postgres_activity_snapshot().await;
    Ok((StatusCode::OK, Json(snap)).into_response())
}

/// Verifies that the calling master-admin session recently confirmed its identity
/// (`reauthentication:confirmed:<sessionId>` in the server cache, or a fresh
/// `SignInAgain` on `"UserSession"`) before running high-impact Enterprise
/// operations (query console, backup restore, backup delete). Fails closed
/// (`503`) if the confirmation cache cannot be read.
pub(crate) async fn require_admin_reauthentication(
    state: &PgGovernanceApiState,
    user_id: &str,
    session_id: Option<&str>,
) -> Result<(), Response> {
    let Some(session_id) = session_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "This change can only be made from a session you signed in to, after you confirm it's you. An API key cannot make it.",
        ));
    };
    let key = ou_auth::reauthentication::reauthentication_confirmed_key(session_id);
    let now_ms = Utc::now().timestamp_millis();
    if let Some(cache) = state.store.cache() {
        match cache.get(&key).await {
            Ok(Some(raw))
                if ou_auth::reauthentication::is_confirmed_record_valid(&raw, user_id, now_ms) =>
            {
                return Ok(());
            }
            Ok(_) => {}
            Err(_) => {
                return Err(thrown(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "We could not confirm it's you right now. Try again in a minute.",
                ));
            }
        }
    }
    if let (Ok(sess_uuid), Ok(user_uuid)) = (Uuid::parse_str(session_id), Uuid::parse_str(user_id))
    {
        let info: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "additionalInfo" FROM "UserSession"
               WHERE _id = $1 AND "userId" = $2 AND "isRevoked" = false AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(sess_uuid)
        .bind(user_uuid)
        .fetch_optional(&state.store.pool)
        .await
        .ok()
        .flatten();
        if is_sign_in_again_confirmed_at(info.flatten().as_ref(), now_ms) {
            return Ok(());
        }
    }
    Err((
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({
            "error": "Confirm it's you before you make this change, then try again.",
            "refusalCode": "reauthentication_required",
            "reauthenticationPurpose": "AdminChange",
        })),
    )
        .into_response())
}

fn is_sign_in_again_confirmed_at(additional_info: Option<&Value>, now_ms: i64) -> bool {
    let Some(sign_in) = ou_auth::request_origin::read_session_sign_in(additional_info) else {
        return false;
    };
    let Some(ou_auth::request_origin::SessionSignInAgain::Confirmed { reauthenticated_at }) =
        sign_in.sign_in_again
    else {
        return false;
    };
    let window_ms = ou_auth::request_origin::REAUTHENTICATION_WINDOW_IN_MINUTES * 60 * 1000;
    reauthenticated_at
        .timestamp_millis()
        .saturating_add(window_ms)
        > now_ms
}

/// `POST /query/{engine}` (`QueryConsole.ts`): JWT-only master admin, refused
/// on OneUptime Cloud and without the InstanceHealth feature; requires recent
/// session reauthentication; a statement that is refused or fails answers
/// `200 { success: false, error }` as Node's does.
async fn pg_admin_health_query(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(engine): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Value>,
) -> Result<Response, Response> {
    let (user_id, session_id) = caller.master_admin_with_session().await?;
    if state.is_billing_enabled {
        return Err(thrown(
            StatusCode::PAYMENT_REQUIRED,
            admin_query_console::QUERY_CONSOLE_NOT_ON_CLOUD_MESSAGE,
        ));
    }
    pg_require_instance_health(&state).await?;
    if !admin_query_console::QUERY_CONSOLE_ENGINES.contains(&engine.as_str()) {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!("Unknown query engine: {engine}"),
        ));
    }
    let query = match &body["query"] {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    if query.trim().is_empty() {
        return Err(thrown(StatusCode::BAD_REQUEST, "A query is required."));
    }
    require_admin_reauthentication(&state, &user_id, session_id.as_deref()).await?;
    let read_only = body["readOnly"] != Value::Bool(false);
    let row_limit = admin_query_console::resolve_row_limit(body.get("maxRows"));
    let store = &state.store;
    let targets = admin_query_console::ConsoleTargets {
        pool: &store.pool,
        clickhouse: &store.clickhouse,
        valkey: store.valkey(),
    };
    let answer =
        admin_query_console::run_console_query(&targets, &engine, &query, read_only, row_limit)
            .await;
    Ok(Json(answer).into_response())
}

pub(crate) fn parse_ch_datetime(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|ndt| ndt.and_utc())
}

#[cfg(test)]
mod reauthentication_tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use ou_auth::reauthentication::reauthentication_confirmed_key;
    use ou_cache::testing::ValkeyAway;
    use ou_cache::{CacheBackend, LocalCacheBackend, ServerCache};
    use ou_db_ch::ClickHouseConfig;
    use serde_json::json;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use std::time::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn test_state(
        cache: Option<Arc<dyn ServerCache>>,
    ) -> Result<PgGovernanceApiState, Box<dyn std::error::Error>> {
        let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
        pool.close().await;
        let clickhouse =
            ou_db_ch::ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let license = Arc::new(LicenseProvider::new(
            Arc::new(crate::license::InMemoryLicenseInputsLoader::new(
                crate::license::LicenseInputs::default(),
            )),
            crate::license::TrustedLicenseKeyRing::empty(),
        ));
        Ok(PgGovernanceApiState {
            is_billing_enabled: false,
            license,
            cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
            store: Arc::new(PgGovernanceStore::new(pool, clickhouse, cache)),
        })
    }

    #[tokio::test]
    async fn require_admin_reauthentication_checks_cache_and_fails_closed() -> TestResult {
        let uid = Uuid::new_v4().to_string();
        let sid = Uuid::new_v4().to_string();

        // Missing or blank session_id -> 400.
        let local = Arc::new(LocalCacheBackend::new(100));
        let state = test_state(Some(local.clone())).await?;
        let err = require_admin_reauthentication(&state, &uid, None)
            .await
            .err()
            .ok_or("expected refusal without session_id")?;
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);

        // Cache miss -> 400 reauthentication_required.
        let err = require_admin_reauthentication(&state, &uid, Some(&sid))
            .await
            .err()
            .ok_or("expected reauthentication_required on cache miss")?;
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(err.into_body(), usize::MAX).await?;
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["refusalCode"], "reauthentication_required");
        assert_eq!(body["reauthenticationPurpose"], "AdminChange");

        // Cache hit for matching user within window -> Ok.
        let key = reauthentication_confirmed_key(&sid);
        let now_ms = Utc::now().timestamp_millis();
        local
            .set(
                &key,
                json!({ "userId": uid, "confirmedAt": now_ms }).to_string(),
                Duration::from_secs(600),
            )
            .await?;
        let confirmed = require_admin_reauthentication(&state, &uid, Some(&sid)).await;
        assert!(confirmed.is_ok());

        // A session no row can have, its id being no UUID -> refused as well.
        let err = require_admin_reauthentication(&state, &uid, Some("not-a-uuid"))
            .await
            .err()
            .ok_or("expected refusal of a session id that is no UUID")?;
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);

        // Cache error -> fails closed with 503 Service Unavailable.
        let failing_state = test_state(Some(Arc::new(ValkeyAway))).await?;
        let err = require_admin_reauthentication(&failing_state, &uid, Some(&sid))
            .await
            .err()
            .ok_or("expected 503 on failing cache")?;
        assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);

        // SignInAgain helper covers confirmed, expired, refused, and missing cases.
        let fresh_at = (Utc::now() - ChronoDuration::minutes(2)).to_rfc3339();
        let stale_at = (Utc::now() - ChronoDuration::minutes(20)).to_rfc3339();
        assert!(!is_sign_in_again_confirmed_at(None, now_ms));
        assert!(!is_sign_in_again_confirmed_at(
            Some(&json!({ "signInMethod": "SAML single sign-on" })),
            now_ms
        ));
        assert!(is_sign_in_again_confirmed_at(
            Some(&json!({
                "signInMethod": "SAML single sign-on",
                "signInAgain": { "reauthenticatedAt": fresh_at }
            })),
            now_ms
        ));
        assert!(!is_sign_in_again_confirmed_at(
            Some(&json!({
                "signInMethod": "SAML single sign-on",
                "signInAgain": { "reauthenticatedAt": stale_at }
            })),
            now_ms
        ));
        Ok(())
    }
}
