//! PostgreSQL/ClickHouse-backed Enterprise Governance & AdminHealth HTTP routers.

use super::store_and_export::{
    AuditExportItem, CustomChannelSendRequest, AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE,
};
use super::*;
use crate::audit_export::{
    build_test_export_record, decrypt_json_secrets, deliver_audit_export_batch,
    merge_secret_overrides, validate_export_destination,
};
use crate::caller::{thrown, with_callers, Caller, EeAuth, Session, NOT_YOUR_PROJECTS_DATA};
use crate::governance::{
    license_required_response, refused_value, stealth_not_found, validate_branding_image_data_url,
    BrandingSettings, BRANDING_IMAGE_CSP, HELP_LINKS_NEED_A_PERSON,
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
use ou_notifications::custom_channel::CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE;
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
    /// Internal cluster secret verified on `/notification/custom-channel/send`.
    pub internal_service_secret: String,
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

/// Builds the PostgreSQL-backed CustomNotificationChannels router
/// (`/notification/custom-channel/send` + `/custom-channel/send`).
pub fn build_pg_custom_channel_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/notification/custom-channel/send",
            post(pg_custom_channel_send),
        )
        .route("/custom-channel/send", post(pg_custom_channel_send))
        .with_state(state);
    with_callers(router, auth)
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

pub(crate) fn gov_db_error(err: sqlx::Error) -> Response {
    tracing::error!(%err, "Governance PostgreSQL query failed");
    thrown(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Database error while processing governance request",
    )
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
        .map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(to_white_label_settings_response(&validated)),
    )
        .into_response())
}

async fn pg_serve_branding_image<F>(
    state: &PgGovernanceApiState,
    selector: F,
    kind: BrandingImageKind,
    allow_ico: bool,
) -> Response
where
    F: FnOnce(&BrandingSettings) -> Option<String>,
{
    if !pg_stealth_branding_allowed(state).await {
        return stealth_not_found();
    }
    let Ok(settings) = state.store.load_branding().await else {
        return stealth_not_found();
    };
    let Some(data_url) = selector(&settings) else {
        return stealth_not_found();
    };
    let Ok(img) = validate_branding_image_data_url(&data_url, allow_ico) else {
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
    (StatusCode::OK, headers, img.bytes).into_response()
}

async fn pg_branding_get_logo(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(
        &state,
        |b| b.logo_data_url.clone(),
        BrandingImageKind::Logo,
        false,
    )
    .await
}

async fn pg_branding_get_dark_logo(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(
        &state,
        |b| b.dark_logo_data_url.clone(),
        BrandingImageKind::DarkLogo,
        false,
    )
    .await
}

async fn pg_branding_get_favicon(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(
        &state,
        |b| b.favicon_data_url.clone(),
        BrandingImageKind::Favicon,
        true,
    )
    .await
}

/// Who may configure, test, or inspect a project's audit log export (`AuditLogExport.ts`).
const AUDIT_LOG_EXPORT_ADMIN_PERMISSIONS: &[&str] = &["ProjectOwner", "ProjectAdmin"];

/// Configuration keys that determine where an audit log export delivers batches.
/// Changing any of these in an unsaved `/test` override drops stored secrets so a
/// caller cannot redirect decrypted credentials to an arbitrary endpoint (#16527).
const AUDIT_EXPORT_TARGET_KEYS: &[&str] = &[
    "url",
    "endpoint",
    "bucket",
    "region",
    "accountName",
    "container",
    "cloud",
    "host",
    "port",
    "protocol",
];

fn normalized_target_field(cfg: &Map<String, Value>, key: &str) -> Option<Value> {
    let value = cfg.get(key).filter(|v| !v.is_null())?;
    match value.as_str() {
        Some(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| Value::String(trimmed.to_string()))
        }
        None => Some(value.clone()),
    }
}

fn audit_export_target_changed(
    stored: &Map<String, Value>,
    effective: &Map<String, Value>,
) -> bool {
    AUDIT_EXPORT_TARGET_KEYS
        .iter()
        .any(|key| normalized_target_field(stored, key) != normalized_target_field(effective, key))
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
            "This credential has read-only access and cannot perform write operations.",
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

async fn run_audit_export_test_request(
    state: &PgGovernanceApiState,
    scope_project_id: Option<Uuid>,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let body: Value = if raw_body.is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_slice(raw_body)
            .map_err(|_| thrown(StatusCode::BAD_REQUEST, "Invalid JSON body"))?
    };
    let (enc_secret, prev_secret) = state.store.encryption_secrets();
    let (dest_type, config, secrets, schema_version) = if let Some(export_id) = body["exportId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    {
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
        let stored_cfg = row_cfg
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let mut cfg = stored_cfg.clone();
        if let Some(patch_cfg) = body["config"].as_object() {
            for (k, v) in patch_cfg {
                cfg.insert(k.clone(), v.clone());
            }
        }
        let merged_sec = if audit_export_target_changed(&stored_cfg, &cfg) {
            merge_secret_overrides(&Map::new(), body["secrets"].as_object())
        } else {
            let stored_sec =
                decrypt_json_secrets(row_sec.as_deref(), &enc_secret, prev_secret.as_deref())
                    .map_err(bad_request_str)?;
            merge_secret_overrides(&stored_sec, body["secrets"].as_object())
        };
        let ver = body["schemaVersion"]
            .as_u64()
            .map(|n| u8::try_from(n.clamp(1, 3)).unwrap_or(3))
            .unwrap_or_else(|| u8::try_from(row_ver.clamp(1, 3)).unwrap_or(1));
        (row_type, cfg, merged_sec, ver)
    } else {
        let Some(dest_type) = body["destinationType"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(thrown(
                StatusCode::BAD_REQUEST,
                "Provide `exportId` or `destinationType` with destination configuration to test.",
            ));
        };
        let cfg = body["config"].as_object().cloned().unwrap_or_default();
        let sec = body["secrets"].as_object().cloned().unwrap_or_default();
        let ver = body["schemaVersion"]
            .as_u64()
            .map(|n| u8::try_from(n.clamp(1, 3)).unwrap_or(3))
            .unwrap_or(3);
        (dest_type.to_string(), cfg, sec, ver)
    };

    if let Err(err) = validate_export_destination(&dest_type, &config, &secrets) {
        return Ok(thrown(StatusCode::BAD_REQUEST, &err.message));
    }

    let now = Utc::now();
    let test_record = build_test_export_record(scope_project_id, schema_version, now);
    let ssrf_policy = state
        .store
        .audit_export_ssrf_policy(scope_project_id.is_none());
    match deliver_audit_export_batch(
        &dest_type,
        &config,
        &secrets,
        "audit-export-test",
        &[test_record],
        &ssrf_policy,
        true,
        now,
    )
    .await
    {
        Ok(receipt) => Ok((
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "isSuccessful": true,
                "message": receipt.message,
                "location": receipt.location,
            })),
        )
            .into_response()),
        Err(err) => Ok((
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": false,
                "isSuccessful": false,
                "message": err.message,
                "error": err.message,
            })),
        )
            .into_response()),
    }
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
    run_audit_export_test_request(&state, Some(project_id), &raw_body).await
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
    run_audit_export_test_request(&state, None, &raw_body).await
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

async fn pg_team_compliance_status(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(team_id_raw): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    let session = caller.session().await?;
    let caller_project_id = session.assert_authenticated_project_member()?;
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
    state
        .store
        .load_branding()
        .await
        .ok()
        .and_then(|branding| branding.product_name)
        .as_deref()
        .map(str::trim)
        .is_some_and(|name| !name.is_empty() && name != "OneUptime")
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
    let stored = state
        .store
        .load_help_and_support()
        .await
        .map_err(gov_db_error)?;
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
        .map_err(gov_db_error)?;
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
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    if !verify_internal_cluster_key(&state.internal_service_secret, &headers) {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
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
        .map_err(|ou_jobs::JobError::Sqlx(err)| gov_db_error(err))?;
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

/// `POST /query/{engine}` (`QueryConsole.ts`): JWT-only master admin, refused
/// on OneUptime Cloud and without the InstanceHealth feature; a statement that
/// is refused or fails answers `200 { success: false, error }` as Node's does.
async fn pg_admin_health_query(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(engine): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Value>,
) -> Result<Response, Response> {
    caller.master_admin().await?;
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

pub(super) fn parse_ch_datetime(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|ndt| ndt.and_utc())
}
