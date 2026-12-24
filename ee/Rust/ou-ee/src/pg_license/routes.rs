//! PostgreSQL-backed Enterprise License client/server HTTP routers and user-count reporting.

use super::emails::*;
use super::*;
use crate::caller::{thrown, with_callers, Caller, EeAuth};
use crate::license::{
    classify_license, compute_effective_user_count, instance_last_communicated_at,
    is_instance_counted_towards_usage, is_license_live, is_timestamp_within_usage_window,
    license_may_replace, license_server_rate_refusal, no_store_json, parse_instance_id, sha256_hex,
    sign_license_token, verify_license_token, ClientPeer, EffectiveLicenseUsageInput,
    LicenseEnvironment, LicenseError, LicenseInputs, LicenseProvider, LicenseServerRateLimitBucket,
    LicenseServerRateLimiter, LicenseStatus, LicenseUserCountSource, GRACE_PERIOD_DAYS,
    INSTANCE_USAGE_FRESHNESS_DAYS, MAX_SELF_SERVED_OFFLINE_INSTALLATIONS,
    OFFLINE_TOKEN_EXPIRED_ERROR, OFFLINE_TOKEN_UNAVAILABLE_ERROR,
};
use crate::license_hooks::mask_license_key;
use crate::server::or_logged;
use aws_lc_rs::signature::Ed25519KeyPair;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_app::licensing::{
    build_license_response, EnterpriseLicensing, LicenseResponseAudience, LicenseResponseData,
};
use ou_base_api::session_token::is_valid_email;
use ou_config::EnvSource;
use ou_http_kit::trusting_process_roots;
use ou_runtime::app_metrics::access::{count_license_sync, LicenseSyncOutcome};
use ou_security::CaptchaVerifier;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Shared PostgreSQL-backed state for the License Client and Cloud License Server routers.
pub struct PgLicenseApiState {
    /// Whether this server runs in billing/Cloud mode (`BILLING_ENABLED`).
    pub is_billing_enabled: bool,
    /// PostgreSQL store for `GlobalConfig` and `EnterpriseLicense*`.
    pub store: Arc<PgLicenseStore>,
    /// Cached self-hosted license provider.
    pub provider: Arc<LicenseProvider>,
    /// Optional Ed25519 signing key pair for issuing tokens.
    pub signing_key: Option<Arc<Ed25519KeyPair>>,
    /// Rate limiter for anonymous license-server routes.
    pub rate_limiter: Arc<LicenseServerRateLimiter>,
    /// CAPTCHA verifier for public portal routes (`CAPTCHA_ENABLED`, `CAPTCHA_SECRET_KEY`).
    pub captcha: CaptchaVerifier,
}

impl fmt::Debug for PgLicenseApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgLicenseApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("has_signing_key", &self.signing_key.is_some())
            .field("captcha", &self.captcha)
            .finish()
    }
}

/// Builds the PostgreSQL-backed self-hosted License Client router (mounted under `/api`).
pub fn build_pg_license_client_router(state: Arc<PgLicenseApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/global-config/license", post(pg_set_global_config_license))
        .route(
            "/global-config/license/refresh",
            post(pg_refresh_global_config_license),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed Cloud License Server & Portal router (mounted under `/api`).
pub fn build_pg_license_server_router(state: Arc<PgLicenseApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/enterprise-license/{id}/active-usage",
            get(pg_get_license_active_usage),
        )
        .route(
            "/enterprise-license/validate",
            post(pg_validate_license_key),
        )
        .route(
            "/enterprise-license/report-user-count",
            post(pg_report_license_user_count),
        )
        .route(
            "/enterprise-license/{id}/offline-token",
            post(pg_issue_offline_token),
        )
        .route(
            "/enterprise-license/{id}/send-license-email",
            post(pg_send_license_email),
        )
        .route(
            "/enterprise-license/{id}/revoke-page-links",
            post(pg_revoke_page_links),
        )
        .route(
            "/enterprise-license-page/details",
            post(pg_license_page_details),
        )
        .route(
            "/enterprise-license-page/license-key",
            post(pg_license_page_key),
        )
        .route(
            "/enterprise-license-page/offline-token",
            post(pg_license_page_offline_token),
        )
        .route(
            "/enterprise-license-page/request-link",
            post(pg_license_page_request_link),
        )
        .with_state(state);
    with_callers(router, auth)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetLicenseBody {
    license_key: Option<String>,
    license_token: Option<String>,
}

const DECLARATIVE_LICENSE_REFUSAL: &str = "This installation's Enterprise license is managed declaratively via ENTERPRISE_LICENSE_TOKEN_FILE or ENTERPRISE_LICENSE_TOKEN. Update the mounted Secret or environment variable to change or renew it.";

fn strip_whitespace(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_whitespace()).collect()
}

async fn build_client_license_write_response(state: &PgLicenseApiState) -> Response {
    state.provider.invalidate();
    let licensing =
        PgEnterpriseLicensing::new(Arc::clone(&state.store), Arc::clone(&state.provider));
    let snapshot = licensing.snapshot().await.ok();
    let seat_usage = licensing.seat_usage().await.ok().flatten();
    let config = state
        .store
        .read_license_response_config()
        .await
        .ok()
        .flatten();
    let settings = state.store.response_settings();
    let body = build_license_response(&LicenseResponseData {
        audience: LicenseResponseAudience::MasterAdmin,
        is_enterprise: true,
        snapshot: snapshot.as_ref(),
        config: config.as_ref(),
        seat_usage: seat_usage.as_ref(),
        settings: &settings,
    });
    (StatusCode::OK, Json(serde_json::Value::Object(body))).into_response()
}

fn parse_optional_rfc3339(raw: Option<&str>) -> Result<Option<DateTime<Utc>>, Response> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    DateTime::parse_from_rfc3339(text)
        .map(|dt| Some(dt.with_timezone(&Utc)))
        .map_err(|_| {
            thrown(
                StatusCode::BAD_REQUEST,
                "License expiration returned from server is invalid.",
            )
        })
}

fn build_license_http_client() -> Result<reqwest::Client, reqwest::Error> {
    trusting_process_roots(reqwest::Client::builder())
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

fn license_validation_transport_error(err: reqwest::Error) -> Response {
    thrown(
        StatusCode::BAD_REQUEST,
        &format!("Failed to validate license key: {err}"),
    )
}

async fn validate_online_license_key(
    state: &PgLicenseApiState,
    license_key: &str,
    is_refresh: bool,
) -> Result<(), Response> {
    let now = Utc::now();
    let inputs = state
        .store
        .load_license_inputs_at(now)
        .await
        .map_err(pg_error_response)?;
    let instance_id = state
        .store
        .ensure_instance_id()
        .await
        .map_err(pg_error_response)?;
    let url = state.store.validation_url();
    let (host, version) = {
        let cfg = state.store.env_cfg.read();
        (cfg.host.clone(), cfg.app_version.clone())
    };
    let client = build_license_http_client().map_err(license_validation_transport_error)?;
    let resp = client
        .post(&url)
        .header(header::CONTENT_TYPE, "application/json")
        .json(&serde_json::json!({
            "licenseKey": license_key,
            "instanceId": instance_id.to_string(),
            "host": host,
            "version": version,
        }))
        .send()
        .await
        .map_err(license_validation_transport_error)?;
    let status = resp.status();
    let payload: serde_json::Value = resp.json().await.unwrap_or_default();
    if !status.is_success() {
        let msg = payload["error"]
            .as_str()
            .or_else(|| payload["message"].as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Failed to validate license key.");
        return Err(thrown(StatusCode::BAD_REQUEST, msg));
    }
    let company_name = payload["companyName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let expires_at = parse_optional_rfc3339(payload["expiresAt"].as_str())?;
    let token = payload["token"]
        .as_str()
        .or_else(|| payload["licenseToken"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let user_limit = payload["userLimit"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok());
    let is_eval = payload["isEvaluationLicense"]
        .as_bool()
        .or_else(|| payload["isEvaluation"].as_bool())
        .unwrap_or(false);
    let current_user_count = payload["currentUserCount"]
        .as_i64()
        .or_else(|| payload["aggregatedUserCount"].as_i64())
        .and_then(|n| i32::try_from(n).ok());
    let user_count_updated_at = payload["userCountUpdatedAt"]
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let instances = payload
        .get("instances")
        .filter(|v| v.is_array())
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));

    let mut candidate_inputs = inputs.clone();
    candidate_inputs.instance_id = Some(instance_id.to_string());
    candidate_inputs.db_token = token.clone();
    candidate_inputs.db_legacy_expires_at = expires_at;
    candidate_inputs.db_legacy_company_name = company_name.clone();
    candidate_inputs.db_legacy_user_limit = user_limit.and_then(|n| u64::try_from(n).ok());
    candidate_inputs.db_legacy_is_evaluation = is_eval;

    let current = classify_license(&inputs, state.provider.key_ring(), now);
    let candidate = classify_license(&candidate_inputs, state.provider.key_ring(), now);
    if !is_refresh && candidate.status == LicenseStatus::Invalid {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!(
                "OneUptime returned a license this installation cannot use: {}. Nothing was changed.",
                candidate.reason.as_deref().unwrap_or("it is not valid")
            ),
        ));
    }
    if !license_may_replace(
        &current,
        &candidate,
        inputs.db_token == candidate_inputs.db_token,
    ) {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "OneUptime returned a license that would downgrade the license this installation already holds. Nothing was changed and the installed license was kept.",
        ));
    }
    let stored_key = if is_refresh {
        license_key.to_string()
    } else {
        payload["licenseKey"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(license_key)
            .to_string()
    };
    state
        .store
        .save_activated_license(
            instance_id,
            Some(&stored_key),
            token.as_deref(),
            company_name.as_deref(),
            expires_at,
            user_limit,
            is_eval,
            current_user_count,
            user_count_updated_at,
            &instances,
        )
        .await
        .map_err(pg_error_response)?;
    Ok(())
}

async fn activate_offline_license_token(
    state: &PgLicenseApiState,
    raw_token: &str,
) -> Result<(), Response> {
    let token = strip_whitespace(raw_token);
    let now = Utc::now();
    let instance_id = state
        .store
        .ensure_instance_id()
        .await
        .map_err(pg_error_response)?;
    let inst_str = instance_id.to_string();
    let claims = match verify_license_token(&token, state.provider.key_ring(), Some(&inst_str)) {
        Ok((_kid, claims)) => claims,
        Err(LicenseError::InstanceMismatch) => {
            return Err(thrown(
                StatusCode::BAD_REQUEST,
                &format!(
                    "This license token is bound to a different OneUptime instance. This installation's instance id is {inst_str}: ask OneUptime for a token issued for it."
                ),
            ));
        }
        Err(LicenseError::UnknownKeyId(_)) => {
            return Err(thrown(
                StatusCode::BAD_REQUEST,
                "This build does not trust the key that signed this token, so it cannot be activated offline. Activate online with your license key instead, or upgrade OneUptime to a release that trusts the key.",
            ));
        }
        Err(err) => {
            return Err(thrown(
                StatusCode::BAD_REQUEST,
                &format!("This license token is not valid: {err}."),
            ));
        }
    };
    if claims.instance_id.is_none() {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!(
                "This license token is not bound to a OneUptime instance, so it cannot be activated offline: it is the token an installation that activates online receives. This installation's instance id is {inst_str}: ask OneUptime for an offline license token issued for it, or activate online with your license key."
            ),
        ));
    }
    let expires_at = DateTime::from_timestamp(claims.exp, 0);
    let mut candidate_inputs = LicenseInputs {
        instance_id: Some(inst_str),
        db_token: Some(token.clone()),
        ..LicenseInputs::default()
    };
    candidate_inputs.is_billing_enabled = false;
    let candidate = classify_license(&candidate_inputs, state.provider.key_ring(), now);
    if candidate.status == LicenseStatus::Expired {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "This license token expired and its grace period is over. Ask OneUptime for a renewed token.",
        ));
    }
    let user_limit = claims.user_limit.and_then(|l| i32::try_from(l).ok());
    state
        .store
        .save_activated_license(
            instance_id,
            None,
            Some(&token),
            Some(&claims.company_name),
            expires_at,
            user_limit,
            claims.is_evaluation,
            None,
            None,
            &serde_json::json!([]),
        )
        .await
        .map_err(pg_error_response)?;
    Ok(())
}

async fn pg_set_global_config_license(
    State(state): State<Arc<PgLicenseApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<SetLicenseBody>,
) -> Response {
    if state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    if state.store.is_declarative_configured() {
        return thrown(StatusCode::BAD_REQUEST, DECLARATIVE_LICENSE_REFUSAL);
    }
    let key = body
        .license_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tok = body
        .license_token
        .as_deref()
        .map(strip_whitespace)
        .filter(|s| !s.is_empty());
    match (key, tok.as_deref()) {
        (Some(_), Some(_)) => {
            return thrown(
                StatusCode::BAD_REQUEST,
                "Send either a license key (online activation) or a license token (offline activation), not both.",
            );
        }
        (None, None) => {
            return thrown(
                StatusCode::BAD_REQUEST,
                "License key is required. To activate an installation that cannot reach oneuptime.com, paste a signed license token instead.",
            );
        }
        (Some(k), None) => {
            if let Err(resp) = validate_online_license_key(&state, k, false).await {
                return resp;
            }
        }
        (None, Some(t)) => {
            if let Err(resp) = activate_offline_license_token(&state, t).await {
                return resp;
            }
        }
    }
    build_client_license_write_response(&state).await
}

async fn pg_refresh_global_config_license(
    State(state): State<Arc<PgLicenseApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(refused) = caller.master_admin().await {
        return refused;
    }
    if state.store.is_declarative_configured() {
        return thrown(StatusCode::BAD_REQUEST, DECLARATIVE_LICENSE_REFUSAL);
    }
    let (_, stored_key, stored_tok) = match state.store.read_client_license().await {
        Ok(tuple) => tuple,
        Err(err) => return pg_error_response(err),
    };
    let Some(license_key) = stored_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    else {
        let is_offline = stored_tok
            .as_deref()
            .map(str::trim)
            .is_some_and(|t| !t.is_empty());
        let msg = if is_offline {
            "This installation was activated offline with a license token, so there is no license key to refresh from OneUptime. Paste a new license token to replace it."
        } else {
            "This installation does not have an enterprise license key yet. Enter a license key to activate it first."
        };
        return thrown(StatusCode::BAD_REQUEST, msg);
    };
    if let Err(resp) = validate_online_license_key(&state, license_key, true).await {
        return resp;
    }
    build_client_license_write_response(&state).await
}

pub(super) fn build_active_usage_payload(
    rec: &PgEnterpriseLicense,
    instances: &[PgLicenseInstance],
    now: DateTime<Utc>,
) -> serde_json::Value {
    let usage_records = instances_to_usage_records(instances);
    let (current_user_count, _) = compute_effective_user_count(&EffectiveLicenseUsageInput {
        instances: &usage_records,
        stored_user_count: rec.current_user_count,
        stored_user_count_updated_at: rec.user_count_updated_at,
        stored_user_count_source: LicenseUserCountSource::parse(rec.user_count_source.as_deref()),
        legacy_user_count: rec.legacy_user_count,
        legacy_user_count_updated_at: rec.legacy_user_count_updated_at,
        now,
    });
    let active_instance_ids: Vec<String> = instances
        .iter()
        .zip(usage_records.iter())
        .filter(|(_, u)| is_instance_counted_towards_usage(u, now))
        .map(|(inst, _)| inst.id.to_string())
        .collect();
    let mut admin_set = BTreeSet::new();
    for inst in instances {
        for email in &inst.master_admin_emails {
            let norm = email.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                admin_set.insert(norm);
            }
        }
    }
    let master_admin_emails: Vec<String> = admin_set.into_iter().collect();
    let freshness = ChronoDuration::days(INSTANCE_USAGE_FRESHNESS_DAYS);
    let mut next_change: Option<DateTime<Utc>> = usage_records
        .iter()
        .filter(|u| is_instance_counted_towards_usage(u, now))
        .filter_map(instance_last_communicated_at)
        .map(|ts| ts + freshness)
        .min();
    if active_instance_ids.is_empty() {
        if let Some(ts) = rec
            .legacy_user_count_updated_at
            .filter(|ts| is_timestamp_within_usage_window(Some(*ts), now))
        {
            let legacy_end = ts + freshness;
            next_change = Some(legacy_end);
        }
    }
    let last_usage_reported_at = instances
        .iter()
        .filter_map(|i| i.last_reported_at)
        .max()
        .or(rec.user_count_updated_at)
        .or(rec.legacy_user_count_updated_at);
    let instances_out = build_instance_summaries(instances, now);
    serde_json::json!({
        "currentUserCount": current_user_count,
        "activeInstanceIds": active_instance_ids,
        "masterAdminEmails": master_admin_emails,
        "calculatedAt": now,
        "lastUsageReportedAt": last_usage_reported_at,
        "nextInstanceStatusChangeAt": next_change,
        "licenseId": rec.id.to_string(),
        "aggregatedUserCount": current_user_count.unwrap_or(0),
        "instances": instances_out,
    })
}

async fn pg_get_license_active_usage(
    State(state): State<Arc<PgLicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    caller.master_admin().await?;
    let Ok(license_id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Some(rec) = state
        .store
        .find_license_by_id(license_id)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let instances = state
        .store
        .list_instances(rec.id)
        .await
        .map_err(pg_error_response)?;
    let now = Utc::now();
    Ok((
        StatusCode::OK,
        Json(build_active_usage_payload(&rec, &instances, now)),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValidateBody {
    #[serde(default)]
    license_key: String,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

pub(super) fn build_validate_response_payload(
    rec: &PgEnterpriseLicense,
    current_user_count: Option<u64>,
    user_count_updated_at: Option<DateTime<Utc>>,
    instances: &[PgLicenseInstance],
    token: Option<&str>,
    now: DateTime<Utc>,
) -> serde_json::Value {
    serde_json::json!({
        "companyName": rec.company_name,
        "expiresAt": rec.expires_at,
        "licenseKey": rec.license_key,
        "userLimit": rec.user_limit,
        "currentUserCount": current_user_count,
        "userCountUpdatedAt": user_count_updated_at,
        "isEvaluationLicense": rec.is_evaluation,
        "instances": build_instance_summaries(instances, now),
        "token": token,
        "valid": true,
        "isEvaluation": rec.is_evaluation,
        "features": ["*"],
        "licenseToken": token,
    })
}

async fn pg_validate_license_key(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<ValidateBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::Validate,
        Some(&body.license_key),
        &headers,
        peer,
    )
    .await
    {
        return Ok(refusal);
    }
    if body.license_key.trim().is_empty() {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key is required"));
    }
    let Some(rec) = state
        .store
        .find_license_by_key(body.license_key.trim())
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key is invalid"));
    };
    if !is_license_live(rec.expires_at, now) {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key has expired"));
    }
    let cleaned_instance_id = body
        .instance_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(ref inst_id) = cleaned_instance_id {
        let upsert = UpsertLicenseInstance {
            license_id: rec.id,
            instance_id: inst_id,
            host: body.host.as_deref(),
            version: body.version.as_deref(),
            user_count: None,
            user_email_hashes: None,
            master_admin_emails: None,
            last_reported_at: None,
        };
        if let Err(msg) = state
            .store
            .upsert_instance(&upsert)
            .await
            .map_err(pg_error_response)?
        {
            return Ok(thrown(StatusCode::BAD_REQUEST, msg));
        }
    }
    let instances = state
        .store
        .list_instances(rec.id)
        .await
        .map_err(pg_error_response)?;
    let usage_records = instances_to_usage_records(&instances);
    let (current_user_count, _) = compute_effective_user_count(&EffectiveLicenseUsageInput {
        instances: &usage_records,
        stored_user_count: rec.current_user_count,
        stored_user_count_updated_at: rec.user_count_updated_at,
        stored_user_count_source: LicenseUserCountSource::parse(rec.user_count_source.as_deref()),
        legacy_user_count: rec.legacy_user_count,
        legacy_user_count_updated_at: rec.legacy_user_count_updated_at,
        now,
    });
    // Online tokens are never bound to a single installation (`LicenseSigner.signOnlineToken`);
    // binding them would let any online key holder mint unlimited offline air-gap tokens.
    let token = sign_pg_license_token(state.signing_key.as_deref(), &rec, None, now);
    Ok((
        StatusCode::OK,
        Json(build_validate_response_payload(
            &rec,
            current_user_count,
            rec.user_count_updated_at,
            &instances,
            token.as_deref(),
            now,
        )),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportBody {
    #[serde(default)]
    license_key: String,
    #[serde(default)]
    instance_id: Option<String>,
    user_count: u64,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    user_email_hashes: Vec<String>,
    #[serde(default)]
    master_admin_emails: Vec<String>,
}

pub(super) fn build_report_response_payload(
    rec: &PgEnterpriseLicense,
    aggregated: u64,
    instances: &[PgLicenseInstance],
    token: Option<&str>,
    now: DateTime<Utc>,
) -> serde_json::Value {
    serde_json::json!({
        "companyName": rec.company_name,
        "expiresAt": rec.expires_at,
        "licenseKey": rec.license_key,
        "userLimit": rec.user_limit,
        "currentUserCount": aggregated,
        "userCountUpdatedAt": now,
        "isEvaluationLicense": rec.is_evaluation,
        "instances": build_instance_summaries(instances, now),
        "token": token,
        "aggregatedUserCount": aggregated,
        "isEvaluation": rec.is_evaluation,
        "licenseToken": token,
    })
}

async fn pg_report_license_user_count(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<ReportBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::ReportUserCount,
        Some(&body.license_key),
        &headers,
        peer,
    )
    .await
    {
        return Ok(refusal);
    }
    let key = body.license_key.trim();
    if key.is_empty() {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key is required"));
    }
    let Some(rec) = state
        .store
        .find_license_by_key(key)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "License key is invalid"));
    };
    let cleaned_instance_id = body
        .instance_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(ref inst_id) = cleaned_instance_id {
        let upsert = UpsertLicenseInstance {
            license_id: rec.id,
            instance_id: inst_id,
            host: body.host.as_deref(),
            version: body.version.as_deref(),
            user_count: Some(body.user_count),
            user_email_hashes: Some(&body.user_email_hashes),
            master_admin_emails: Some(&body.master_admin_emails),
            last_reported_at: Some(now),
        };
        if let Err(msg) = state
            .store
            .upsert_instance(&upsert)
            .await
            .map_err(pg_error_response)?
        {
            return Ok(thrown(StatusCode::BAD_REQUEST, msg));
        }
    } else {
        state
            .store
            .record_legacy_user_count(rec.id, body.user_count, now)
            .await
            .map_err(pg_error_response)?;
    }
    let aggregated = state
        .store
        .reconcile_license_usage_with_mode(rec.id, now, true)
        .await
        .map_err(pg_error_response)?;
    let instances = state
        .store
        .list_instances(rec.id)
        .await
        .map_err(pg_error_response)?;
    // Online tokens are never bound to a single installation (`LicenseSigner.signOnlineToken`);
    // binding them would let any online key holder mint unlimited offline air-gap tokens.
    let token = sign_pg_license_token(state.signing_key.as_deref(), &rec, None, now);
    Ok((
        StatusCode::OK,
        Json(build_report_response_payload(
            &rec,
            aggregated,
            &instances,
            token.as_deref(),
            now,
        )),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfflineTokenBody {
    instance_id: String,
    #[serde(default)]
    environment: Option<LicenseEnvironment>,
}

async fn pg_issue_offline_token(
    State(state): State<Arc<PgLicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<OfflineTokenBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    caller.master_admin().await?;
    let Some(instance_id) = parse_instance_id(&body.instance_id) else {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "instanceId must be a valid UUID",
        ));
    };
    let Some(kp) = state.signing_key.as_deref() else {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            OFFLINE_TOKEN_UNAVAILABLE_ERROR,
        ));
    };
    let Ok(license_id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Some(rec) = state
        .store
        .find_license_by_id(license_id)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let now = Utc::now();
    if !is_license_live(rec.expires_at, now) {
        return Ok(thrown(StatusCode::BAD_REQUEST, OFFLINE_TOKEN_EXPIRED_ERROR));
    }
    let (kid, token) = sign_license_token(
        kp,
        pg_license_claims(&rec, Some(instance_id.clone()), body.environment, now),
    );
    state
        .store
        .record_activity(
            rec.id,
            ACTIVITY_OFFLINE_TOKEN_ISSUED,
            Some(&instance_id),
            None,
            Some(rec.expires_at),
        )
        .await
        .map_err(pg_error_response)?;
    let mut resp = serde_json::json!({
        "token": token,
        "kid": kid,
        "licenseId": rec.id.to_string(),
        "instanceId": instance_id,
        "expiresAt": rec.expires_at,
        "licenseToken": token,
    });
    if let Some(env) = body.environment {
        resp["environment"] = serde_json::json!(env);
    }
    Ok(no_store_json(StatusCode::OK, resp))
}

async fn pg_send_license_email(
    State(state): State<Arc<PgLicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    caller.master_admin().await?;
    let Ok(license_id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Some(rec) = state
        .store
        .find_license_by_id(license_id)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let now = Utc::now();
    let (mailer, public_url) = state.store.configured_mailer_and_url();
    // Sent again by a master admin: no key, so it goes whatever was sent before.
    let outcome = state
        .store
        .send_license_email_now(&rec, false, None, mailer.as_deref(), &public_url, now)
        .await
        .map_err(pg_error_response)?;
    let (delivery_status, recipients) = (outcome.delivery, outcome.recipients);
    if delivery_status != DELIVERY_FAILED {
        sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "isLicenseEmailPending" = false,
                   "customerNotifiedExpiresAt" = $2,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(rec.id)
        .bind(rec.expires_at)
        .execute(&state.store.pool)
        .await
        .map_err(pg_error_response)?;
    }
    let sent = matches!(delivery_status, DELIVERY_SENT | DELIVERY_PARTLY_SENT);
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "deliveryStatus": delivery_status,
            "recipients": recipients,
            "sent": sent,
        })),
    )
        .into_response())
}

async fn pg_revoke_page_links(
    State(state): State<Arc<PgLicenseApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    caller.master_admin().await?;
    let Ok(license_id) = Uuid::parse_str(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if state
        .store
        .find_license_by_id(license_id)
        .await
        .map_err(pg_error_response)?
        .is_none()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let revoked = state
        .store
        .revoke_access_links(license_id, Utc::now())
        .await
        .map_err(pg_error_response)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "revokedCount": revoked })),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PortalTokenBody {
    token: String,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    environment: Option<LicenseEnvironment>,
}

pub(super) fn build_license_page_details_payload(
    opened: &PgOpenedLicensePage,
    instances: &[PgLicenseInstance],
    offline_history: &[(String, DateTime<Utc>)],
    can_issue_offline_tokens: bool,
    now: DateTime<Utc>,
) -> serde_json::Value {
    let rec = &opened.license;
    let usage_records = instances_to_usage_records(instances);
    let (user_count, _) = compute_effective_user_count(&EffectiveLicenseUsageInput {
        instances: &usage_records,
        stored_user_count: rec.current_user_count,
        stored_user_count_updated_at: rec.user_count_updated_at,
        stored_user_count_source: LicenseUserCountSource::parse(rec.user_count_source.as_deref()),
        legacy_user_count: rec.legacy_user_count,
        legacy_user_count_updated_at: rec.legacy_user_count_updated_at,
        now,
    });
    let grace_ends_at = rec.expires_at + ChronoDuration::days(GRACE_PERIOD_DAYS);
    let installations: Vec<serde_json::Value> = instances
        .iter()
        .map(|inst| {
            serde_json::json!({
                "host": inst.host,
                "version": inst.oneuptime_version,
                "userCount": inst.user_count,
                "lastReportedAt": inst.last_reported_at,
            })
        })
        .collect();
    let offline_installations: Vec<serde_json::Value> = offline_history
        .iter()
        .map(|(instance_id, last_issued_at)| {
            serde_json::json!({
                "instanceId": instance_id,
                "lastIssuedAt": last_issued_at,
            })
        })
        .collect();
    let offline_left = MAX_SELF_SERVED_OFFLINE_INSTALLATIONS.saturating_sub(offline_history.len());
    serde_json::json!({
        "companyName": rec.company_name,
        "maskedLicenseKey": mask_license_key(&rec.license_key),
        "expiresAt": rec.expires_at,
        "graceEndsAt": grace_ends_at,
        "isEvaluation": rec.is_evaluation,
        "userLimit": rec.user_limit,
        "userCount": user_count,
        "installations": installations,
        "canIssueOfflineTokens": can_issue_offline_tokens,
        "offlineInstallations": offline_installations,
        "offlineInstallationsLeft": offline_left,
        "viewerEmail": opened.viewer_email,
        "linkExpiresAt": opened.link_expires_at,
        "features": ["*"],
    })
}

async fn pg_license_page_details(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return Ok(refusal);
    }
    let now = Utc::now();
    let hash = sha256_hex(body.token.trim());
    let Some(opened) = state
        .store
        .open_access_link_by_hash(&hash, now)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(no_store_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "Not found"}),
        ));
    };
    let instances = state
        .store
        .list_instances(opened.license.id)
        .await
        .map_err(pg_error_response)?;
    let offline_history = state
        .store
        .list_offline_token_installation_history(opened.license.id)
        .await
        .map_err(pg_error_response)?;
    let payload = build_license_page_details_payload(
        &opened,
        &instances,
        &offline_history,
        state.signing_key.is_some() && is_license_live(opened.license.expires_at, now),
        now,
    );
    Ok(no_store_json(StatusCode::OK, payload))
}

async fn pg_license_page_key(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }
    let now = Utc::now();
    let hash = sha256_hex(body.token.trim());
    let opened = match state.store.open_access_link_by_hash(&hash, now).await {
        Ok(Some(opened)) => opened,
        Ok(None) => {
            return no_store_json(
                StatusCode::NOT_FOUND,
                serde_json::json!({"error": "Not found"}),
            );
        }
        Err(err) => return pg_error_response(err),
    };
    let recorded = state
        .store
        .record_activity_detailed(
            opened.license.id,
            ACTIVITY_LICENSE_KEY_SHOWN,
            None,
            None,
            Some(opened.license.expires_at),
            None,
            None,
            None,
            Some(&opened.viewer_email),
        )
        .await;
    or_logged(
        recorded,
        not_recorded(ACTIVITY_LICENSE_KEY_SHOWN, opened.license.id),
    );
    no_store_json(
        StatusCode::OK,
        serde_json::json!({ "licenseKey": opened.license.license_key }),
    )
}

async fn pg_license_page_offline_token(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<PortalTokenBody>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let now = Utc::now();
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::LicensePage,
        Some(&body.token),
        &headers,
        peer,
    )
    .await
    {
        return Ok(refusal);
    }
    let Some(ref raw_instance_id) = body.instance_id else {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "instanceId is required"}),
        ));
    };
    let Some(inst_id) = parse_instance_id(raw_instance_id) else {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "instanceId must be a valid UUID"}),
        ));
    };
    let hash = sha256_hex(body.token.trim());
    let Some(opened) = state
        .store
        .open_access_link_by_hash(&hash, now)
        .await
        .map_err(pg_error_response)?
    else {
        return Ok(no_store_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "Not found"}),
        ));
    };
    let rec = &opened.license;
    let installations = state
        .store
        .list_offline_token_installations(rec.id)
        .await
        .map_err(pg_error_response)?;
    if !installations.contains(&inst_id)
        && installations.len() >= MAX_SELF_SERVED_OFFLINE_INSTALLATIONS
    {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({
                "error": format!(
                    "This license has offline license tokens for {} installations already. To add another installation, write to sales@oneuptime.com.",
                    installations.len()
                )
            }),
        ));
    }
    let Some(kp) = state.signing_key.as_deref() else {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": OFFLINE_TOKEN_UNAVAILABLE_ERROR }),
        ));
    };
    if !is_license_live(rec.expires_at, now) {
        return Ok(no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": OFFLINE_TOKEN_EXPIRED_ERROR }),
        ));
    }
    let (_kid, tok) = sign_license_token(
        kp,
        pg_license_claims(rec, Some(inst_id.clone()), body.environment, now),
    );
    state
        .store
        .record_activity_detailed(
            rec.id,
            ACTIVITY_OFFLINE_TOKEN_ISSUED,
            Some(&inst_id),
            None,
            Some(rec.expires_at),
            None,
            None,
            None,
            Some(&opened.viewer_email),
        )
        .await
        .map_err(pg_error_response)?;
    let mut resp = serde_json::json!({
        "token": tok,
        "instanceId": inst_id,
        "expiresAt": rec.expires_at,
        "licenseToken": tok,
    });
    if let Some(env) = body.environment {
        resp["environment"] = serde_json::json!(env);
    }
    Ok(no_store_json(StatusCode::OK, resp))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestLinkBody {
    #[serde(default)]
    email: String,
    #[serde(default)]
    captcha_token: Option<String>,
}

async fn send_request_link_emails(
    store: &PgLicenseStore,
    email: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let (mailer, public_url) = store.configured_mailer_and_url();
    let base = public_url.trim_end_matches('/');
    let licenses = store.find_licenses_for_contact_email(email).await?;
    for license in licenses {
        let (token, _) = store.create_access_link(license.id, email, now).await?;
        let delivery = if let Some(ref mailer) = mailer {
            let page_url = format!("{base}/accounts/enterprise-license/{token}");
            let mut vars = serde_json::Map::new();
            vars.insert(
                "companyName".to_string(),
                serde_json::json!(license.company_name),
            );
            vars.insert("licensePageUrl".to_string(), serde_json::json!(page_url));
            vars.insert("homeUrl".to_string(), serde_json::json!(base));
            if mailer
                .send_template(
                    email,
                    &format!(
                        "Your OneUptime Enterprise license link for {}",
                        license.company_name
                    ),
                    "EnterpriseLicensePageLink.hbs",
                    vars,
                    None,
                )
                .await
                .is_ok()
            {
                DELIVERY_SENT
            } else {
                DELIVERY_FAILED
            }
        } else {
            DELIVERY_FAILED
        };
        let recipients = [email.to_string()];
        let recorded = store
            .record_activity_detailed(
                license.id,
                ACTIVITY_PAGE_LINK_EMAIL,
                None,
                Some(delivery),
                Some(license.expires_at),
                None,
                None,
                Some(&recipients),
                Some(email),
            )
            .await;
        or_logged(recorded, not_recorded(ACTIVITY_PAGE_LINK_EMAIL, license.id));
    }
    Ok(())
}

/// What the log says of a line that is missing in the history of `license_id`.
fn not_recorded(activity: &str, license_id: Uuid) -> String {
    format!("Enterprise license server: could not record {activity} for license {license_id}")
}

async fn pg_license_page_request_link(
    State(state): State<Arc<PgLicenseApiState>>,
    headers: HeaderMap,
    ClientPeer(peer): ClientPeer,
    Json(body): Json<RequestLinkBody>,
) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = license_server_rate_refusal(
        &state.rate_limiter,
        LicenseServerRateLimitBucket::LicensePage,
        None,
        &headers,
        peer,
    )
    .await
    {
        return refusal;
    }
    let client_ip = state.rate_limiter.resolve_client_ip(&headers, peer);
    if let Err(err) = state
        .captcha
        .verify(body.captcha_token.as_deref(), client_ip.as_deref())
        .await
    {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": err.to_string() }),
        );
    }
    let email = body.email.trim().to_ascii_lowercase();
    if is_valid_email(&email) {
        if let Some(refusal) = state
            .rate_limiter
            .license_page_link_email_refusal(&headers, peer, &email)
            .await
        {
            return refusal;
        }
        let store = Arc::clone(&state.store);
        let now = Utc::now();
        ou_runtime::requests::spawn(async move {
            if let Err(err) = send_request_link_emails(&store, &email, now).await {
                tracing::error!(%err, "failed to send requested license page links");
            }
        });
    }
    no_store_json(
        StatusCode::OK,
        serde_json::json!({
            "message": "If an enterprise license is associated with this email, a fresh access link has been sent."
        }),
    )
}

/// Outcome of executing `EnterpriseLicense:ReportUserCount`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportUserCountOutcome {
    /// Whether a report was sent to the license server.
    pub reported: bool,
    /// Number of distinct hashed users found on this installation.
    pub local_user_count: u64,
    /// Aggregated user count returned by the server, if any.
    pub aggregated_user_count: Option<u64>,
}

fn lic_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

/// Resolves the daily `report-user-count` endpoint URL from `env`, defaulting to
/// [`DEFAULT_ENTERPRISE_LICENSE_SERVER_URL`] unless explicitly disabled via
/// `ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL=none|off|disabled`.
pub fn resolve_report_user_count_url(env: &EnvSource) -> Option<String> {
    if let Some(explicit) = env.get_non_empty("ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL") {
        let lower = explicit.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "none" | "off" | "disabled") {
            return None;
        }
    }
    if let Some(explicit) =
        license_endpoint_override(env, "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL")
    {
        return Some(explicit);
    }
    Some(format!(
        "{}/api/enterprise-license/report-user-count",
        resolve_enterprise_license_server_url(env)
    ))
}

async fn fetch_license_report_response(
    client: &reqwest::Client,
    report_url: &str,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let resp = client
        .post(report_url)
        .header(header::CONTENT_TYPE, "application/json")
        .json(payload)
        .send()
        .await
        .map_err(lic_err_str)?;
    if !resp.status().is_success() {
        return Err(format!("license server returned HTTP {}", resp.status()));
    }
    resp.json().await.map_err(lic_err_str)
}

/// Executes the `EnterpriseLicense:ReportUserCount` job against PostgreSQL and
/// the configured license server URL (defaulting to [`DEFAULT_ENTERPRISE_LICENSE_SERVER_URL`]).
pub async fn run_report_user_count(
    store: &PgLicenseStore,
    provider: &LicenseProvider,
    env: &EnvSource,
    now: DateTime<Utc>,
) -> Result<ReportUserCountOutcome, String> {
    if store.is_billing_enabled() {
        return Ok(ReportUserCountOutcome {
            reported: false,
            local_user_count: 0,
            aggregated_user_count: None,
        });
    }
    let (_, license_key, _license_token) =
        store.read_client_license().await.map_err(lic_err_str)?;
    let Some(license_key) = license_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    else {
        return Ok(ReportUserCountOutcome {
            reported: false,
            local_user_count: 0,
            aggregated_user_count: None,
        });
    };

    let instance_id = store.ensure_instance_id().await.map_err(lic_err_str)?;
    let (email_hashes, master_admin_emails) = store
        .collect_user_report_data()
        .await
        .map_err(lic_err_str)?;
    let local_user_count = email_hashes.len() as u64;

    let Some(report_url) = resolve_report_user_count_url(env) else {
        return Ok(ReportUserCountOutcome {
            reported: false,
            local_user_count,
            aggregated_user_count: None,
        });
    };

    let client = build_license_http_client().map_err(lic_err_str)?;
    let payload = serde_json::json!({
        "licenseKey": license_key,
        "userCount": local_user_count,
        "instanceId": instance_id.to_string(),
        "host": env.get_non_empty("HOST"),
        "version": env.get_non_empty("APP_VERSION"),
        "userEmailHashes": email_hashes,
        "masterAdminEmails": master_admin_emails,
    });
    let body = fetch_license_report_response(&client, &report_url, &payload)
        .await
        .inspect_err(|_| count_license_sync(LicenseSyncOutcome::Error))?;
    let aggregated = body["currentUserCount"]
        .as_u64()
        .or_else(|| body["aggregatedUserCount"].as_u64());
    let returned_token = body["token"]
        .as_str()
        .or_else(|| body["licenseToken"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let returned_expires_at = body["expiresAt"]
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let returned_company = body["companyName"].as_str().map(ToString::to_string);
    let has_user_limit = body.get("userLimit").is_some();
    let returned_user_limit = body["userLimit"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok());
    let returned_is_eval = body["isEvaluationLicense"]
        .as_bool()
        .or_else(|| body["isEvaluation"].as_bool());
    let returned_instances = body.get("instances").filter(|v| v.is_array()).cloned();

    let mut update = LicenseSyncUpdate {
        license_token: returned_token.clone(),
        expires_at: returned_expires_at,
        company_name: returned_company.clone(),
        user_limit: returned_user_limit,
        update_user_limit: has_user_limit,
        is_evaluation: returned_is_eval,
        current_user_count: aggregated.and_then(|n| i32::try_from(n).ok()),
        user_count_updated_at: Some(now),
        instances: returned_instances,
    };

    // Never-downgrade guard: if the returned license terms downgrade the installed license,
    // keep the installed license terms AND still persist usage figures (count, timestamp, instances).
    let current_inputs = store
        .load_license_inputs_at(now)
        .await
        .map_err(lic_err_str)?;
    let mut candidate_inputs = current_inputs.clone();
    if let Some(tok) = returned_token {
        candidate_inputs.db_token = Some(tok);
    }
    if let Some(exp) = returned_expires_at {
        candidate_inputs.db_legacy_expires_at = Some(exp);
    }
    if let Some(comp) = returned_company {
        candidate_inputs.db_legacy_company_name = Some(comp);
    }
    if has_user_limit {
        candidate_inputs.db_legacy_user_limit =
            returned_user_limit.and_then(|n| u64::try_from(n).ok());
    }
    if let Some(eval) = returned_is_eval {
        candidate_inputs.db_legacy_is_evaluation = eval;
    }
    let current_snap = classify_license(&current_inputs, provider.key_ring(), now);
    let candidate_snap = classify_license(&candidate_inputs, provider.key_ring(), now);
    let downgrade_refused = !license_may_replace(
        &current_snap,
        &candidate_snap,
        current_inputs.db_token == candidate_inputs.db_token,
    );
    if downgrade_refused {
        const DOWNGRADE_REFUSED: &str = "EnterpriseLicense:ReportUserCount refused license term downgrade; preserving installed license while saving usage figures.";
        tracing::warn!("{DOWNGRADE_REFUSED}");
        update.license_token = None;
        update.expires_at = None;
        update.company_name = None;
        update.user_limit = None;
        update.update_user_limit = false;
        update.is_evaluation = None;
    }

    let has_any_update = update.license_token.is_some()
        || update.expires_at.is_some()
        || update.company_name.is_some()
        || update.update_user_limit
        || update.is_evaluation.is_some()
        || update.current_user_count.is_some()
        || update.instances.is_some();

    store
        .apply_client_sync(&update)
        .await
        .map_err(lic_err_str)?;
    provider.invalidate();
    let _ = provider.get_snapshot(now).await;
    count_license_sync(if downgrade_refused {
        LicenseSyncOutcome::DowngradeRefused
    } else if !has_any_update {
        LicenseSyncOutcome::Empty
    } else {
        LicenseSyncOutcome::Success
    });
    Ok(ReportUserCountOutcome {
        reported: true,
        local_user_count,
        aggregated_user_count: aggregated,
    })
}
