//! Phase 5 Wave 5 (`#13743`), Wave 6 (`#13744`), and Phase 5.9 (`#13766`)
//! Platform Domain crate (`ou-domain-platform`).
//!
//! Provides complete, zero-unsafe Rust domain engines and Axum routers for:
//! - SLOs, SLIs, Error Budgets, Burn Rate Rules, Policy Tiers, Deploy Gate,
//!   Release Check (`HTTP 412`), and Monthly Reports (`slo`)
//! - Status Pages, Subscribers (including legacy non-mutating unsubscribe),
//!   RSS & `/llms.txt`, Scheduled Maintenance forward-only stages & batched
//!   monitor pause/release, and Public/Custom-Domain Forms (`status_pages_forms`)
//! - Security Cases, Playbook Runs (two-person rule, target narrowing, CAS, undo),
//!   Watchlists, Attack Campaigns, Firewall Blocklist Feeds (constant fallback,
//!   24h rotation grace), Data Observability, Data Security, and Data Sources (`security_data`)
//! - Dashboards, PublicDashboard (`/llms.txt` + 404/`noindex`), Mattermost,
//!   VideoCall OAuth (Zoom/Google Meet/MS Teams), and Topology (`dashboards_integrations`)
//! - RFC 5545 `.ics` Calendar Feeds, ShortLinks, ToolImport (11 sources, human-only),
//!   and `StatusAPI` / `VersionAPI` (`ical_shortlink_import_ops`).

pub mod ai_answers;
pub mod calendar_feed_cache;
pub mod calendar_feed_urls;
pub mod caller;
pub mod caller_guard;
mod canary_gate;
pub mod cloud_audit_security_events;
pub mod connect_callback;
pub mod custom_domain_readiness;
pub mod dashboards_integrations;
pub mod data_observability;
pub mod data_security;
pub mod detection_reads;
pub mod detection_rule_draft;
pub mod detection_rule_evaluator;
pub mod detection_rule_exceptions;
pub mod detection_rule_retrohunt;
mod detection_rule_routes;
pub mod drop_filter_impact;
#[cfg(test)]
mod error_answers_tests;
pub mod external_calendar_read_now;
pub mod file_response;
pub mod ical_shortlink_import_ops;
pub mod live_data_source;
pub mod maintenance_calendar;
pub mod message_queue_topology;
pub mod network_address_names;
pub mod node_rows;
pub mod not_served;
pub mod oauth_state;
pub mod oncall_calendar_feed;
pub mod openstack_audit_join;
mod pg_content;
mod pg_forms_security;
mod pg_ops;
mod pg_slo;
mod pg_status_page;
pub mod pg_store;
mod pg_subscribers;
mod pg_topology;
pub mod privacy_erasure;
pub mod probe_data_queues;
pub mod production_health;
pub mod production_review;
pub mod public_dashboard;
pub mod public_dashboard_lists;
pub mod public_dashboard_metrics;
pub mod public_dashboard_promql;
pub mod public_form;
pub mod receiving_gaps;
pub mod refused_telemetry;
pub mod request_transport;
pub mod rule_run;
pub mod rule_run_permission;
pub mod scrub_rule_helpers;
pub mod scrub_rule_readers;
pub mod security_arrivals;
pub mod security_attack_campaigns;
pub mod security_automatic_response;
mod security_block_check;
pub mod security_block_destinations;
mod security_block_reads;
pub mod security_blocklist_feed_health;
pub mod security_blocklist_reconciler;
pub mod security_campaign_containment;
pub mod security_case_ai_hold;
pub mod security_case_ai_hold_words;
mod security_case_ai_look;
pub mod security_case_ai_response;
pub mod security_case_ai_runs;
mod security_case_ai_triage;
pub mod security_case_ai_weekly_digest;
pub mod security_case_connections;
pub mod security_case_context;
mod security_case_entity_activity;
pub mod security_case_event_evidence;
mod security_case_follow_ups;
pub mod security_case_incident_links;
pub mod security_case_ingest;
pub mod security_case_matches;
pub mod security_case_notifications;
pub mod security_case_pull_request_follower;
pub mod security_case_step_checks;
pub mod security_case_targets;
pub mod security_case_triage;
pub mod security_case_values;
pub mod security_cloud_waf;
pub mod security_connections;
pub mod security_data;
pub mod security_data_arrivals;
pub mod security_data_hooks;
pub mod security_detection;
pub mod security_entity_links;
pub mod security_entity_risk;
pub mod security_event_alerting;
pub mod security_event_dedupe;
pub mod security_event_forward;
pub mod security_event_rows;
mod security_event_scope;
pub mod security_event_store_once;
pub mod security_hunts;
pub mod security_incident_security;
pub mod security_kept_matches;
mod security_log_line_check;
pub mod security_log_scan;
pub mod security_own_load_balancers;
pub mod security_playbook_ai_fix;
pub mod security_playbook_blocklist;
pub mod security_playbook_containment;
pub mod security_playbook_decision;
mod security_playbook_launches;
pub mod security_playbook_one_step;
pub mod security_playbook_webhook;
mod security_project_turns;
pub mod security_protected_addresses;
pub mod security_protected_entities;
pub mod security_protected_indicators;
mod security_repeat_offenders_route;
pub mod security_request_trace;
pub mod security_rule_library;
pub mod security_sensitive_files;
pub mod security_setup;
pub mod security_signals;
pub mod security_telemetry_scan;
pub mod security_threat_intel_lookup;
pub mod security_threats_waiting;
pub mod security_trusted_proxies;
pub mod security_user_erasure;
mod security_user_erasure_progress;
pub mod security_value_match;
pub mod security_vault_lookups;
pub mod security_watchlists;
mod served_route;
pub mod service_map_details;
mod service_window;
pub mod sigma_clickhouse;
pub mod sigma_correlations;
pub mod slack_connect;
pub mod slack_settings;
pub mod slo;
pub mod slo_evaluator;
pub mod slo_feed;
mod slo_history;
pub mod slo_metric_counting;
pub mod slo_metrics;
pub mod slo_notifications;
pub mod slo_request_filter;
pub mod slo_templates;
pub mod state;
pub mod status_page_content;
pub mod status_page_listing_monitors;
mod status_page_reach;
pub mod status_page_subscribers;
pub mod status_page_test_report;
pub mod status_page_undelivered_report;
pub mod status_page_uptime;
pub mod status_pages_forms;
pub mod teams_app;
pub mod teams_connect;
pub mod telemetry_field_readers;
mod telemetry_reads;
#[cfg(feature = "testing")]
pub mod testing;
pub mod threat_intel;
pub mod tool_import;
pub mod topology;
pub mod video_call_oauth;
mod workspace_connecting;
pub mod workspace_routes;
pub mod workspace_user_group_routes;

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
pub use caller::{PlatformAuth, RequestHeaders};
use ou_analytics_api::AnalyticsApiError;
use ou_db_pg::{
    plan_required_message, DatabaseRequestType, DbError, InteractionProps, PlanType,
    READ_ONLY_CREDENTIAL_MESSAGE, SUBSCRIPTION_UNPAID_MESSAGE,
};
use ou_runtime::requests::{answer_error, answer_unexplained};
pub use ou_security::ip_allowlist_allows;
use ou_security::{PublicDashboardRateLimitBucket, RateLimitDecision};
use ou_wire::{ErrorField, ExceptionCode};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor};
use ou_workers::owed_notices::{register_notice, register_notice_of_the_catalog};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use state::{CallerPrincipal, CredentialKind, PlatformDomainState};
use std::sync::Arc;
use thiserror::Error;

/// Exact message returned when a project's plan cannot be confirmed while billing is enabled
/// (`CallerPlan.PLAN_UNKNOWN_MESSAGE`).
pub const PLAN_UNKNOWN_MESSAGE: &str = "OneUptime could not confirm which plan this project is on, so nothing was changed. Please try again in a moment.";

/// Enforces `checkFeatureIsOnPlan` / `TestSendAccess`: returns HTTP 402
/// (`PaymentRequiredException`) when `is_billing_enabled` is true and the
/// project's subscription is unpaid or below `required`, or HTTP 422
/// (`NotAuthorizedException`) when the project's plan is unknown.
/// Root and master-admin callers are never held to a plan.
pub fn check_feature_is_on_plan(
    config: &state::PlatformConfig,
    props: &InteractionProps,
    required: PlanType,
) -> Result<(), (ExceptionCode, String)> {
    if !config.is_billing_enabled || props.is_root || props.is_master_admin {
        return Ok(());
    }
    if required == PlanType::Free {
        return Ok(());
    }
    let Some(plan) = props.current_plan else {
        return Err((
            ExceptionCode::NotAuthorizedException,
            PLAN_UNKNOWN_MESSAGE.to_string(),
        ));
    };
    if props.is_subscription_unpaid {
        return Err((
            ExceptionCode::PaymentRequiredException,
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    if plan.satisfies(required) {
        return Ok(());
    }
    Err((
        ExceptionCode::PaymentRequiredException,
        plan_required_message(required),
    ))
}

/// Enforces [`check_feature_is_on_plan`] returning a [`PlatformError`].
pub fn assert_on_plan(
    config: &state::PlatformConfig,
    props: &InteractionProps,
    required: PlanType,
) -> Result<(), PlatformError> {
    check_feature_is_on_plan(config, props, required)
        .map_err(|(code, message)| PlatformError::Refused { code, message })
}

/// `PublicDashboardRateLimit.getMiddleware` for a master password route
/// (`bucket` is `MasterPassword` or `StatusPageMasterPassword`), ahead of
/// everything the route does: an attempt counted against `resource_key`
/// (the dashboard or status page the path names, as
/// `PublicDashboardRateLimit` keys it) and against the caller's address,
/// refused once either has had its attempts this window, and refused too
/// while the attempts cannot be counted, since the count is all that bounds
/// guessing.
pub async fn limit_password_attempts(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    bucket: PublicDashboardRateLimitBucket,
    resource_key: &str,
) -> Result<(), PlatformError> {
    // `resolveClientIp`: everyone whose address cannot be told shares one
    // bucket, "unknown".
    let client_ip = headers.client_ip().unwrap_or("unknown");
    match state
        .public_dashboard_rate_limit
        .consume(bucket, resource_key, client_ip)
        .await
    {
        RateLimitDecision::Allowed => Ok(()),
        RateLimitDecision::RateLimited {
            retry_after_seconds,
            ..
        } => Err(PlatformError::TooManyRequests {
            message: "Too many password attempts. Please try again later.".to_string(),
            retry_after_secs: retry_after_seconds,
        }),
        RateLimitDecision::CounterUnavailable => Err(PlatformError::ServiceUnavailable {
            message: "Unable to verify the password right now. Please try again shortly."
                .to_string(),
            retry_after_secs: None,
        }),
    }
}

/// `PublicDashboardRateLimit.getMiddleware` for public dashboard read and
/// PromQL routes (`bucket` is `Read` or `PromQl`): counts against
/// `resource_key` and the caller's address, refuses with 429 + `Retry-After`
/// once either limit is reached, and fails open when the counter store is
/// unavailable (unlike password attempt buckets, which fail closed with 503).
pub async fn limit_public_dashboard(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    bucket: PublicDashboardRateLimitBucket,
    resource_key: &str,
) -> Result<(), PlatformError> {
    if bucket.fails_closed() {
        return limit_password_attempts(state, headers, bucket, resource_key).await;
    }
    let client_ip = headers.client_ip().unwrap_or("unknown");
    match state
        .public_dashboard_rate_limit
        .consume(bucket, resource_key, client_ip)
        .await
    {
        RateLimitDecision::Allowed => Ok(()),
        RateLimitDecision::RateLimited {
            retry_after_seconds,
            ..
        } => Err(PlatformError::TooManyRequests {
            message: "Too many requests. Please try again later.".to_string(),
            retry_after_secs: retry_after_seconds,
        }),
        RateLimitDecision::CounterUnavailable => {
            tracing::warn!(
                bucket = bucket.as_str(),
                resource_key,
                "PublicDashboardRateLimit counter unavailable; allowing public dashboard read unthrottled"
            );
            Ok(())
        }
    }
}

/// Unified wire-compliant HTTP error type for `ou-domain-platform`.
#[derive(Debug, Clone, Error)]
pub enum PlatformError {
    /// HTTP 400 Bad Data.
    #[error("{0}")]
    BadData(String),
    /// HTTP 401 Not Authenticated.
    #[error("{0}")]
    NotAuthenticated(String),
    /// HTTP 403 Forbidden.
    #[error("{0}")]
    Forbidden(String),
    /// HTTP 404 Not Found.
    #[error("{0}")]
    NotFound(String),
    /// HTTP 405 Method Not Allowed with required `Allow` header.
    #[error("{message}")]
    MethodNotAllowed {
        /// Constant error message.
        message: String,
        /// Allowed HTTP methods header value.
        allow: &'static str,
    },
    /// HTTP 409 Conflict.
    #[error("{0}")]
    Conflict(String),
    /// HTTP 412 Precondition Failed carrying an exact JSON response payload
    /// (used by `release-check` when `failWithStatusCode = true` and `!isSafeToContinue`).
    #[error("Precondition failed")]
    PreconditionFailed(Value),
    /// HTTP 415 Unsupported Media Type, thrown by a Node route (`UnsupportedMediaTypeException`),
    /// so its message is `error`, as in [`PlatformError::Thrown`].
    #[error("{0}")]
    UnsupportedMediaType(String),
    /// HTTP 422 Not Authorized (OneUptime `NotAuthorizedException` convention).
    #[error("{0}")]
    NotAuthorized(String),
    /// HTTP 429 Too Many Requests with `Retry-After` seconds.
    #[error("{message}")]
    TooManyRequests {
        /// Human-readable rate-limit refusal.
        message: String,
        /// Whole seconds until retry.
        retry_after_secs: u64,
    },
    /// HTTP 500 Internal Server Error, in a developer's words: the answer says that nothing
    /// explains it, and the log says why. One in words meant for the person is
    /// [`PlatformError::Refused`] or [`PlatformError::Thrown`].
    #[error("{0}")]
    Internal(String),
    /// [`PlatformError::Internal`] of a route whose errors Express's error handler answers, so in
    /// `error`, as in [`PlatformError::Thrown`].
    #[error("{0}")]
    ThrownInternal(String),
    /// A credential refused as Node refuses it: its exception code and message.
    #[error("{message}")]
    Refused {
        /// The exception Node answers with.
        code: ExceptionCode,
        /// Its message.
        message: String,
    },
    /// An exception a Node route throws and Express's error handler answers
    /// (`expressErrorHandler`): the exception's status, and its message as
    /// `error` rather than `message`.
    #[error("{message}")]
    Thrown {
        /// The exception Node throws.
        code: ExceptionCode,
        /// Its message.
        message: String,
    },
    /// HTTP 503 Service Unavailable with optional `Retry-After` seconds.
    #[error("{message}")]
    ServiceUnavailable {
        /// Human-readable unavailability message.
        message: String,
        /// Optional `Retry-After` seconds.
        retry_after_secs: Option<u64>,
    },
}

impl PlatformError {
    /// HTTP 500 in words meant for the person, unlike those of [`Self::Internal`].
    pub(crate) fn failed(message: impl Into<String>) -> Self {
        Self::Refused {
            code: ExceptionCode::ServerException,
            message: message.into(),
        }
    }

    /// What Express's error handler answers for an error of the database's service a route throws.
    pub(crate) fn thrown(error: DbError) -> Self {
        match error {
            DbError::Database(why) => Self::ThrownInternal(why),
            error => Self::Thrown {
                code: error.exception_code(),
                message: error.to_string(),
            },
        }
    }

    /// [`Self::thrown`], for an error of a read of telemetry.
    pub(crate) fn thrown_read(error: AnalyticsApiError) -> Self {
        match error {
            AnalyticsApiError::Internal(why) => Self::ThrownInternal(why),
            error => Self::Thrown {
                code: error.exception_code(),
                message: error.to_string(),
            },
        }
    }
}

impl IntoResponse for PlatformError {
    fn into_response(self) -> Response {
        let retry_after = match &self {
            Self::TooManyRequests {
                retry_after_secs, ..
            } => Some((*retry_after_secs).max(1)),
            Self::ServiceUnavailable {
                retry_after_secs, ..
            } => *retry_after_secs,
            _ => None,
        };
        let (code, message) = match self {
            Self::PreconditionFailed(payload) => {
                return (StatusCode::PRECONDITION_FAILED, Json(payload)).into_response()
            }
            Self::UnsupportedMediaType(message) => {
                return (
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    Json(serde_json::json!({ "error": message })),
                )
                    .into_response()
            }
            Self::MethodNotAllowed { message, allow } => {
                return (
                    StatusCode::METHOD_NOT_ALLOWED,
                    [(header::ALLOW, HeaderValue::from_static(allow))],
                    Json(serde_json::json!({ "message": message })),
                )
                    .into_response()
            }
            Self::Internal(why) => return answer_unexplained(why, ErrorField::Message),
            Self::ThrownInternal(why) => return answer_unexplained(why, ErrorField::Error),
            Self::Thrown { code, message } => {
                return answer_error(code, &message, ErrorField::Error, None, None)
            }
            Self::Refused { code, message } => (code, message),
            Self::BadData(message) => (ExceptionCode::BadDataException, message),
            Self::NotAuthenticated(message) => (ExceptionCode::NotAuthenticatedException, message),
            Self::Forbidden(message) => (ExceptionCode::ForbiddenException, message),
            Self::NotFound(message) => (ExceptionCode::NotFoundException, message),
            Self::Conflict(message) => (ExceptionCode::ConflictException, message),
            Self::NotAuthorized(message) => (ExceptionCode::NotAuthorizedException, message),
            Self::TooManyRequests { message, .. } => {
                (ExceptionCode::TooManyRequestsException, message)
            }
            Self::ServiceUnavailable { message, .. } => {
                (ExceptionCode::ServiceUnavailableException, message)
            }
        };
        answer_error(code, &message, ErrorField::Message, None, retry_after)
    }
}

// ============================================================================
// Caller Principal Extraction & CommonAPI Guards
// ============================================================================

/// The caller the caller layer verified, or `None` if anonymous (or refused).
pub fn extract_principal(headers: &RequestHeaders) -> Option<CallerPrincipal> {
    headers.principal()
}

/// Requires any authenticated credential (HTTP 401 on anonymous; a refused
/// credential is answered with its refusal).
pub fn assert_credentials_present(
    headers: &RequestHeaders,
) -> Result<CallerPrincipal, PlatformError> {
    headers.require_principal()
}

/// Requires an interactive human user session + project membership (HTTP 401 on anonymous,
/// **HTTP 422** on API keys or non-members, HTTP 400 on missing `tenantid`).
pub fn assert_authenticated_project_member(
    headers: &RequestHeaders,
) -> Result<(CallerPrincipal, String, String), PlatformError> {
    let principal = assert_credentials_present(headers)?;
    // extract_principal names a user for a session, and for nothing else.
    let Some(user_id) = principal.user_id.clone() else {
        return Err(PlatformError::NotAuthorized(
            "This action requires a signed-in user session; API keys are not permitted."
                .to_string(),
        ));
    };
    let project_id = principal
        .project_id
        .clone()
        .ok_or_else(|| PlatformError::BadData("tenantid header is required.".to_string()))?;
    if !principal.is_project_member {
        return Err(PlatformError::NotAuthorized(
            "You are not a member of this project.".to_string(),
        ));
    }
    Ok((principal, user_id, project_id))
}

/// Requires either a project member session OR a project API key with `tenantid`.
pub fn assert_authenticated_project_principal(
    headers: &RequestHeaders,
) -> Result<(CallerPrincipal, String), PlatformError> {
    let principal = assert_credentials_present(headers)?;
    let project_id = principal
        .project_id
        .clone()
        .ok_or_else(|| PlatformError::BadData("tenantid header is required.".to_string()))?;
    if principal.kind == CredentialKind::HumanSession && !principal.is_project_member {
        return Err(PlatformError::NotAuthorized(
            "You are not a member of this project.".to_string(),
        ));
    }
    Ok((principal, project_id))
}

/// Refuses mutating operations from read-only credentials (e.g., read-only MCP tokens).
pub fn assert_can_write(principal: &CallerPrincipal) -> Result<(), PlatformError> {
    if principal.is_read_only {
        return Err(PlatformError::NotAuthorized(
            READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Whether a read of `table_name` in `project_id` made as the caller (Node's
/// `findOneBy` with their props, behind `UserMiddleware.getUserMiddleware`)
/// could find anything: they are a member of that project who may read the
/// table. A refused credential is refused, as the middleware refuses it.
pub fn caller_reads_in_project(
    headers: &RequestHeaders,
    project_id: &str,
    table_name: &str,
) -> Result<bool, PlatformError> {
    Ok(headers.caller()?.is_some_and(|principal| {
        principal.project_id.as_deref() == Some(project_id)
            && principal.is_project_member
            && principal.may(table_name, DatabaseRequestType::Read)
    }))
}

/// Requires the caller to be allowed `op` on records of `table_name`
/// (`CommonAPI.assertCanReadTable` and its kin), refused with `error_message`
/// (HTTP 422) otherwise.
pub fn assert_table_permission(
    principal: &CallerPrincipal,
    table_name: &str,
    op: DatabaseRequestType,
    error_message: &str,
) -> Result<(), PlatformError> {
    if principal.may(table_name, op) {
        return Ok(());
    }
    Err(PlatformError::NotAuthorized(error_message.to_string()))
}

// ============================================================================
// Top-Level Axum Router Builder
// ============================================================================

/// Builds the complete `ou-domain-platform` Axum `Router` mounting all Wave 5,
/// Wave 6, and Phase 5.9 routes under `/api`, root StatusPage/PublicDashboard
/// RSS & `/llms.txt` routes, and `StatusAPI`/`VersionAPI` on both `/{appName}` and `/`.
///
/// Every route tells its caller apart with `auth` (see [`caller`]).
pub fn build_router(state: Arc<PlatformDomainState>, auth: PlatformAuth) -> Router {
    routes(state, auth, ical_shortlink_import_ops::ops_routes)
}

/// The routes [`build_router`] mounts, without `StatusAPI`'s and
/// `VersionAPI`'s (`/status`, `/status/live`, `/status/ready`, `/version`,
/// `/app-name` and the rest): for a server whose runtime answers those
/// itself, as `ou_runtime::build_runtime_router` does. Merging both would
/// panic on the overlap.
pub fn build_router_without_probes(state: Arc<PlatformDomainState>, auth: PlatformAuth) -> Router {
    routes(state, auth, Router::new)
}

/// The routes [`build_router_without_probes`] mounts under `/api`, without
/// the status pages' and public dashboards' feeds at the root (`/rss`,
/// `/llms.txt`, `/status-page/:statusPageId/rss` and `/llms.txt`,
/// `/public-dashboard/:dashboardId/llms.txt`): for a server whose frontends
/// answer those, as ou-app's do.
pub fn build_api_router(state: Arc<PlatformDomainState>, auth: PlatformAuth) -> Router {
    caller::with_callers(Router::new().nest("/api", api_routes()), auth).with_state(state)
}

fn api_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .merge(slo::routes())
        .merge(canary_gate::routes())
        .merge(status_pages_forms::api_routes())
        .merge(security_data::routes())
        .merge(dashboards_integrations::api_routes())
        .merge(ical_shortlink_import_ops::api_routes())
        .merge(workspace_routes::routes())
        .merge(workspace_user_group_routes::routes())
}

fn routes(
    state: Arc<PlatformDomainState>,
    auth: PlatformAuth,
    probes: fn() -> Router<Arc<PlatformDomainState>>,
) -> Router {
    let mut api_router = api_routes();

    let app_name = state.config.app_name.trim().trim_matches('/').to_string();
    if app_name.is_empty() || app_name == "api" {
        api_router = api_router.merge(probes());
    }

    let mut root = Router::new()
        .nest("/api", api_router)
        .merge(probes())
        .merge(status_pages_forms::root_serve_routes())
        .merge(dashboards_integrations::root_public_dashboard_routes());

    if !app_name.is_empty() && app_name != "api" {
        root = root.nest(&format!("/{app_name}"), probes());
    }

    caller::with_callers(root, auth).with_state(state)
}

/// Registers every real `ou-domain-platform` background worker executor on
/// `registry` (overriding default stubs in `ou-workers`):
/// - Security SIEM, Detection Rules, Threat Intel, Hunts, Watchlists, Entity Risk,
///   Security Cases ops, and Blocklist Feed Health (`#14474`, `#14475`)
/// - Security Blocklist Reconciler (`#14476`); the playbook runs are `ou-domain-security`'s
/// - Data Security content scanning & Data Observability table health (`#14477`)
/// - Unified SLO evaluation, burn-rate rules, and error-budget policy tiers (`#14461`)
/// - GDPR Personal Data & RUM Session Erasure (`#14442`)
/// - Moving over from PagerDuty and Opsgenie: reading a tool, importing what
///   was chosen, and sweeping runs that went quiet (`#14473`)
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_executors_with_ai(registry, deps, None);
}

/// Registers every real `ou-domain-platform` background worker executor, passing `project_llm`
/// to those that triage new security cases and work them with OneUptime AI, so the server's AI
/// provider and budget checks say whether they may.
pub fn register_executors_with_ai(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    project_llm: Option<Arc<dyn ou_ai::ProjectLlm>>,
) {
    security_case_follow_ups::register(registry, deps, project_llm.clone());
    let mut detection_exec = security_detection::SecurityDetectionAndOpsExecutor::new(deps.clone());
    if let Some(llm) = project_llm {
        detection_exec = detection_exec.with_project_llm(llm);
    }
    let detection_ops: Arc<dyn DomainJobExecutor> = Arc::new(detection_exec);
    for job_name in [
        "DetectionRules:EvaluateDetectionRules",
        "DetectionRules:EvaluateRealTime",
        "SecurityEvents:PollSecurityEventConnections",
        "SecurityEvents:RunSecurityEventConnection",
        "SecurityEvents:ScanLogsForSecurityEvents",
        "SecurityEvents:ScanTelemetryForSecurityEvents",
        "SecurityEvents:ForwardSecurityEvents",
        "ThreatIntel:PollThreatIntelFeeds",
        "ThreatIntel:MatchThreatIntelIndicators",
        "SecurityHunts:RunScheduledHunts",
        "SecurityWatchlists:ReadListsFromUrls",
        "SecurityWatchlists:RemoveExpiredValues",
        "SecurityEntityRisk:Refresh",
        "SecurityEntityRisk:RecomputeProject",
        "SecurityCases:ReviewAiHolds",
        "SecurityCases:WorkCasesWithAi",
        "SecurityCases:CheckResponseTargets",
        "SecurityCases:SendAiWeeklyDigest",
        "SecurityCases:SendNotification",
        "SecurityCases:CloseSourceAlerts",
        "SecurityBlocklist:CheckFeedsAreRead",
        "SecurityBlocklist:PurgeFeedFetches",
    ] {
        registry.register_job(job_name, Arc::clone(&detection_ops));
    }
    register_notice_of_the_catalog::<security_hunts::notifications::HuntFound>(registry, deps);
    register_notice::<security_blocklist_feed_health::StoppedReading>(registry, deps);
    register_notice::<data_security::ai::containment_notice::ChangeMadeWithoutAsking>(
        registry, deps,
    );
    register_notice::<data_security::fix_not_applied_notice::FixNotApplied>(registry, deps);

    security_threats_waiting::register(registry, deps);
    security_data_hooks::slo_left_open::register(registry, deps);

    let step_checks: Arc<dyn DomainJobExecutor> =
        Arc::new(security_case_step_checks::SecurityCaseStepCheckExecutor::new(deps.clone()));
    for job_name in [
        security_case_step_checks::CHECK_RESPONSE_STEPS_JOB,
        security_case_step_checks::CHECK_RESPONSE_STEPS_NOW_JOB,
    ] {
        registry.register_job(job_name, Arc::clone(&step_checks));
    }

    let playbooks_blocks: Arc<dyn DomainJobExecutor> =
        Arc::new(security_playbook_blocklist::SecurityPlaybookBlocklistExecutor::new(deps.clone()));
    for job_name in [
        "SecurityBlocklist:ReconcileSecurityBlocklist",
        "SecurityBlocklist:ReconcileProject",
        "SecurityBlocklist:ExpireSecurityBlocks",
        "SecurityAutomaticResponse:RecordBlocksTakingHold",
        "SecurityAutomaticResponse:LiftOnDoubt",
        "SecurityAutomaticResponse:FinishTrials",
    ] {
        registry.register_job(job_name, Arc::clone(&playbooks_blocks));
    }

    let data_stores: Arc<dyn DomainJobExecutor> =
        Arc::new(data_observability::store_scanner::DataStoreScannerExecutor::new(deps.clone()));
    for job_name in [
        "DataObservability:CollectDueStores",
        "DataObservability:CollectStore",
        "DataObservability:SyncBiDashboards",
        "DataObservability:CountWatchedTables",
    ] {
        registry.register_job(job_name, Arc::clone(&data_stores));
    }

    let table_usage: Arc<dyn DomainJobExecutor> =
        Arc::new(data_observability::table_usage_jobs::TableUsageExecutor::new(deps.clone()));
    for job_name in [
        data_observability::table_usage_jobs::DISCOVER_FOR_PROJECTS_JOB,
        data_observability::table_usage_jobs::DISCOVER_JOB,
    ] {
        registry.register_job(job_name, Arc::clone(&table_usage));
    }

    registry.register_job(
        data_observability::owed_metrics::WRITE_OWED_METRICS_JOB,
        Arc::new(data_observability::owed_metrics::WriteOwedMetricsExecutor::new(deps.clone())),
    );

    registry.register_job(
        data_observability::set_up_on_save::SET_UP_SAVED_RECORDS_JOB,
        Arc::new(data_observability::set_up_on_save::SetUpSavedRecordsExecutor::new(deps.clone())),
    );

    let data_security: Arc<dyn DomainJobExecutor> = Arc::new(
        data_security::executor::DataSecurityExecutor::new(deps.clone()),
    );
    for job_name in data_security::executor::JOBS {
        registry.register_job(job_name, Arc::clone(&data_security));
    }
    for spec in &data_security::executor::JOBS_NODE_DID_NOT_HAVE {
        registry.register_job(spec.name, Arc::clone(&data_security));
    }
    registry.register_extra_jobs(&data_security::executor::JOBS_NODE_DID_NOT_HAVE);

    registry.register_job(
        "Slo:EvaluateSlos",
        Arc::new(slo_evaluator::SloEvaluateExecutor::new(deps.clone())),
    );
    slo_notifications::register_executors(registry, deps);
    registry.register_job(
        "SecurityEvents:EraseUsers",
        Arc::new(privacy_erasure::SecurityUserErasureExecutor::new(
            deps.clone(),
        )),
    );
    registry.register_job(
        "ToolImport:RunToolImport",
        Arc::new(tool_import::worker::RunToolImportExecutor::new(
            deps.clone(),
        )),
    );
    registry.register_job(
        "ToolImport:SweepStaleToolImports",
        Arc::new(tool_import::worker::SweepToolImportsExecutor::new(
            deps.clone(),
        )),
    );
    // CloudConnection:Read keeps the connected cloud accounts' audit records as security events
    // while the project's Cloud audit logs are on (#15658).
    ou_domain_core::infra_jobs::connection_reads::register_cloud_read_executor_with_audit(
        registry,
        deps,
        Arc::new(cloud_audit_security_events::PlatformCloudAuditSink::new(
            deps.clone(),
        )),
    );
}

#[cfg(test)]
mod behind_a_proxy_tests;
