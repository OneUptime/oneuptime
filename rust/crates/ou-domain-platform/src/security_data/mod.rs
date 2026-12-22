//! Wave 6: `DetectionRuleAPI`, `SecurityCaseAPI`, `SecurityCaseContextAPI`,
//! `SecurityCaseEvidenceAPI`, `SecurityPlaybookRunAPI` (two-person rule, target
//! narrowing, atomic CAS, per-target undo), `SecurityWatchlistAPI`,
//! `SecurityAttackCampaignAPI`, `SecurityBlock*API`, `SecurityBlocklistFeedAPI`
//! (unauthenticated firewall feeds + constant fallback + 24h rotation grace),
//! `DataObservabilityAPI`, `DataSecurityAPI`, and `DataSourceAPI` (100,000-char
//! query cap + <=100 serviceIds / <=100 seriesLabels narrowing).

use crate::security_connections;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::routing::{any, get, post};
use axum::Router;
use chrono::Utc;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Constants
// ============================================================================

/// Upper bound on `DataSourceAPI` query text (`100,000` chars).
pub const DATA_SOURCE_MAX_QUERY_LENGTH: usize = 100_000;
/// Maximum service IDs in `DataSourceAPI` narrowing (`100`).
pub const DATA_SOURCE_MAX_NARROWING_SERVICES: usize = 100;
/// Maximum series labels in `DataSourceAPI` narrowing (`100`).
pub const DATA_SOURCE_MAX_NARROWING_LABELS: usize = 100;
/// Maximum character length of a single narrowing label key or value (`4096`).
pub const DATA_SOURCE_MAX_NARROWING_TEXT_LENGTH: usize = 4096;

/// Allowed HTTP methods on firewall blocklist feed routes.
pub const BLOCKLIST_FEED_ALLOWED_METHODS: &str = "GET, HEAD, OPTIONS";
/// Constant 404 body for blocklist feed misses (never echoes URL or secret).
pub const BLOCKLIST_FEED_NOT_FOUND_MESSAGE: &str = "Not found.";
/// HTTP Basic auth realm for blocklist feeds.
pub const BLOCKLIST_FEED_REALM: &str = "OneUptime blocklist feed";
/// The Basic challenge a feed asked for without its secret answers with:
/// `Basic realm="<BLOCKLIST_FEED_REALM>", charset="UTF-8"`, as
/// SecurityBlocklistFeedAPI sends it.
pub const BLOCKLIST_FEED_CHALLENGE: &str =
    "Basic realm=\"OneUptime blocklist feed\", charset=\"UTF-8\"";
/// Retry-After seconds when protected-address lookup is unavailable.
pub const BLOCKLIST_FEED_RETRY_AFTER_SECS: u64 = 60;
/// Rotation grace period for the replaced blocklist feed secret (24 hours).
pub const BLOCKLIST_FEED_ROTATION_GRACE_HOURS: i64 = 24;

/// Maximum approval comment length on `SecurityPlaybookRunAPI`.
pub const APPROVAL_COMMENT_MAX_LENGTH: usize = 2000;
/// Exact error message when a playbook starter attempts to approve their own run.
pub const SELF_APPROVAL_REFUSED_MESSAGE: &str =
    "You started this run, so someone else must approve its steps.";

// ============================================================================
// Pure Validators: DataSourceAPI Narrowing
// ============================================================================

/// Validates `serviceIds` narrowing parameter: `None` or array of `<= 100` valid UUIDs.
pub fn validate_narrowing_service_ids(
    value: Option<&Value>,
) -> Result<Option<Vec<String>>, PlatformError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) => {
            if arr.len() > DATA_SOURCE_MAX_NARROWING_SERVICES {
                return Err(PlatformError::BadData(
                    "The services this query reads are not a list of up to 100 service IDs. Send serviceIds as a list of service IDs, or leave it out to read every service you may read.".to_string(),
                ));
            }
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(PlatformError::BadData(
                        "The services this query reads are not a list of up to 100 service IDs. Send serviceIds as a list of service IDs, or leave it out to read every service you may read.".to_string(),
                    ));
                };
                if Uuid::parse_str(s).is_err() {
                    return Err(PlatformError::BadData(
                        "The services this query reads are not a list of up to 100 service IDs. Send serviceIds as a list of service IDs, or leave it out to read every service you may read.".to_string(),
                    ));
                }
                ids.push(s.to_string());
            }
            Ok(if ids.is_empty() { None } else { Some(ids) })
        }
        Some(_) => Err(PlatformError::BadData(
            "The services this query reads are not a list of up to 100 service IDs. Send serviceIds as a list of service IDs, or leave it out to read every service you may read.".to_string(),
        )),
    }
}

/// Validates `seriesLabels` narrowing parameter: `None` or object of `<= 100` string labels.
pub fn validate_narrowing_series_labels(
    value: Option<&Value>,
) -> Result<Option<Map<String, Value>>, PlatformError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => {
            if map.len() > DATA_SOURCE_MAX_NARROWING_LABELS {
                return Err(PlatformError::BadData(
                    "The series this query reads is not an object of up to 100 labels, each with a text value. Send seriesLabels as the series' labels, or leave it out to read every series.".to_string(),
                ));
            }
            for (k, v) in map {
                let Some(s) = v.as_str() else {
                    return Err(PlatformError::BadData(
                        "The series this query reads is not an object of up to 100 labels, each with a text value. Send seriesLabels as the series' labels, or leave it out to read every series.".to_string(),
                    ));
                };
                if k.len() > DATA_SOURCE_MAX_NARROWING_TEXT_LENGTH
                    || s.len() > DATA_SOURCE_MAX_NARROWING_TEXT_LENGTH
                {
                    return Err(PlatformError::BadData(
                        "The series this query reads is not an object of up to 100 labels, each with a text value. Send seriesLabels as the series' labels, or leave it out to read every series.".to_string(),
                    ));
                }
            }
            Ok(Some(map.clone()))
        }
        Some(_) => Err(PlatformError::BadData(
            "The series this query reads is not an object of up to 100 labels, each with a text value. Send seriesLabels as the series' labels, or leave it out to read every series.".to_string(),
        )),
    }
}

// ============================================================================
// Router Mounting
// ============================================================================

fn detection_and_case_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- DetectionRuleAPI --
        .route(
            "/detection-rule/draft-with-ai",
            post(crate::detection_rule_draft::post_draft_with_ai),
        )
        .route(
            "/detection-rule/retrohunt",
            post(crate::detection_rule_retrohunt::post_retrohunt),
        )
        .route(
            "/detection-rule/retention",
            post(crate::detection_rule_routes::post_retention),
        )
        .route(
            "/detection-rule/late-arrivals",
            post(crate::detection_rule_routes::post_late_arrivals),
        )
        .route(
            "/detection-rule/uncounted",
            post(crate::detection_rule_routes::post_uncounted),
        )
        // -- SecurityCaseAPI --
        .route("/security-case/overview", post(security_case_overview))
        .route(
            "/security-case/entity-activity",
            post(crate::security_case_entity_activity::post_entity_activity),
        )
        .route(
            "/security-case/connections",
            post(crate::security_case_connections::routes::post_connections),
        )
        .route(
            "/security-case/connections/telemetry",
            post(crate::security_case_connections::routes::post_connections_telemetry),
        )
        .route(
            "/security-case/resource-security",
            post(crate::security_case_connections::routes::post_resource_security),
        )
        .route(
            "/security-case/resource-security-scope",
            post(crate::security_case_connections::routes::post_resource_security_scope),
        )
        .route(
            "/security-case/incident-security",
            post(crate::security_incident_security::post_incident_security),
        )
        .route(
            "/security-case/setup/status",
            post(crate::security_setup::post_setup_status),
        )
        .route(
            "/security-case/setup/turn-on-recommended",
            post(crate::security_setup::post_turn_on_recommended),
        )
        .route(
            "/security-case/setup/test",
            post(crate::security_setup::post_setup_test),
        )
        .route(
            "/security-case/{caseId}/declare-incident",
            post(security_case_declare_incident),
        )
        .route(
            "/security-case/{caseId}/ai-triage",
            post(security_case_ai_triage),
        )
        .route(
            "/security-case/{caseId}/ai-triage/start",
            post(security_case_ai_triage_start),
        )
        .route(
            "/security-case/{caseId}/ai-triage/evidence",
            post(security_case_ai_triage_evidence),
        )
        .route(
            "/security-case/{caseId}/ai-response",
            post(security_case_ai_response),
        )
        .route(
            "/security-case/{caseId}/ai-response/start",
            post(security_case_ai_response_start),
        )
        .route(
            "/security-case/{caseId}/ai-response/take-over",
            post(security_case_ai_response_take_over),
        )
        .route(
            "/security-case/{caseId}/ai-response/page-now",
            post(security_case_ai_response_page_now),
        )
        .route(
            "/security-case/{caseId}/ai-response/actions/{actionId}/approve",
            post(security_case_ai_response_approve),
        )
        .route(
            "/security-case/{caseId}/ai-response/actions/{actionId}/decline",
            post(security_case_ai_response_decline),
        )
        // DataSecurity exposure assessment mounted under /security-case/{caseId} (matching param name!)
        .route(
            "/security-case/{caseId}/exposure-assessment",
            post(crate::data_security::exposure::routes::read_assessment),
        )
        // A person starts it, and says where the people live and whose data it is.
        .route(
            "/security-case/{caseId}/exposure-assessment/assess",
            post(crate::data_security::exposure::routes::assess_exposure),
        )
        .route(
            "/security-case/{caseId}/exposure-assessment/people",
            post(crate::data_security::exposure::routes::people_places),
        )
        .route(
            "/security-case/{caseId}/exposure-assessment/held-for",
            post(crate::data_security::exposure::routes::data_held_for),
        )
        // OneUptime AI writes it up when a person asks, and a person writes a part themselves.
        .route(
            "/security-case/{caseId}/exposure-assessment/draft",
            post(crate::data_security::exposure::routes::draft_exposure),
        )
        .route(
            "/security-case/{caseId}/exposure-assessment/edit",
            post(crate::data_security::exposure::routes::edit_exposure),
        )
        // Reads the store's own access logs for the exposure window (#10951).
        .route(
            "/security-case/{caseId}/exposure-assessment/read-logs",
            post(crate::data_security::exposure::routes::read_logs),
        )
        // -- SecurityCaseContextAPI --
        .route(
            "/security-case-context/matches",
            post(crate::security_case_context::routes::post_matches),
        )
        .route(
            "/security-case-context/impact",
            post(crate::security_case_context::routes::post_impact),
        )
        .route(
            "/security-case-context/story",
            post(crate::security_case_context::routes::post_story),
        )
        // -- SecurityCaseEvidenceAPI --
        .route(
            "/security-case-evidence/file/{projectId}/{evidenceId}",
            get(security_case_evidence_file),
        )
        .route(
            "/security-case-evidence/add-events",
            post(crate::security_case_event_evidence::post_add_events),
        )
}

fn playbook_and_block_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- SecurityPlaybookRunAPI --
        .route(
            "/security-playbook-run/{runId}/approve",
            post(playbook_run_approve),
        )
        .route(
            "/security-playbook-run/{runId}/reject",
            post(playbook_run_reject),
        )
        .route(
            "/security-playbook-run/{runId}/approval",
            post(playbook_run_approval_readout),
        )
        .route(
            "/security-playbook-run/{runId}/undo",
            post(playbook_run_undo),
        )
        .route(
            "/security-playbook-run/block-address",
            post(crate::security_playbook_one_step::post_block_address),
        )
        .route(
            "/security-playbook-run/block-campaign",
            post(crate::security_playbook_one_step::post_block_campaign),
        )
        // -- SecurityWatchlistAPI --
        .merge(crate::security_watchlists::routes::routes())
        // -- SecurityAttackCampaignAPI --
        .merge(crate::security_attack_campaigns::routes())
        // -- Security Block / Policy / Connections --
        .route(
            "/security-automatic-response-policy/overview",
            post(crate::security_automatic_response::overview::post_overview),
        )
        .route(
            "/security-block/check",
            post(crate::security_block_check::post_check),
        )
        .route(
            "/security-block/destinations",
            post(crate::security_block_reads::post_destinations),
        )
        .route(
            "/security-block/for-values",
            post(crate::security_block_reads::post_for_values),
        )
        .route(
            "/security-block/repeat-offenders",
            post(crate::security_repeat_offenders_route::post_repeat_offenders),
        )
        .route(
            "/security-block-cloud-waf/candidates",
            post(crate::security_cloud_waf::routes::post_candidates),
        )
        .route(
            "/security-block-cloud-waf/check-access",
            post(crate::security_cloud_waf::routes::post_check_access),
        )
        .route(
            "/security-block-cloud-waf/{cloudWafId}/check",
            post(crate::security_cloud_waf::routes::post_check),
        )
        .route(
            "/security-block-cloud-waf/{cloudWafId}/put-back",
            post(crate::security_cloud_waf::routes::post_put_back),
        )
        .route(
            "/security-block-cloud-waf/{cloudWafId}/remove",
            post(crate::security_cloud_waf::routes::post_remove),
        )
        .route(
            "/security-event-connection/test",
            post(security_connections::post_test),
        )
        .route(
            "/security-event-connection/field-choices",
            post(security_connections::post_field_choices),
        )
        .route(
            "/security-event-connection/{connectionId}/run",
            post(security_connections::post_run),
        )
        .route(
            "/security-event-connection/{connectionId}/crowdsec/lift-ban",
            post(security_connections::post_crowdsec_lift_ban),
        )
        .route(
            "/security-event-connection/{connectionId}/blocking/{action}",
            post(security_connections::post_blocking),
        )
        .route(
            "/security-event-destination/test",
            post(crate::security_event_forward::destination_test::post_test),
        )
        .route(
            "/security-protected-entity/automatic",
            post(automatic_protections),
        )
        .route(
            "/security-trusted-proxies/automatic",
            post(crate::security_trusted_proxies::post_automatic),
        )
        .route(
            "/security-log-lines/check",
            post(crate::security_log_line_check::post_check),
        )
        .route(
            "/security-user-erasure-request/progress",
            post(crate::security_user_erasure_progress::post_progress),
        )
        // -- SecurityBlocklistFeedAPI (unauthenticated firewall routes + secret rotation) --
        .route("/blocklist-feed", any(blocklist_feed_fallback))
        .route("/blocklist-feed/{*rest}", any(blocklist_feed_dispatch))
        .route(
            "/security-blocklist-feed/{id}/rotate-secret",
            post(blocklist_feed_rotate_secret),
        )
        .route(
            "/security-blocklist-feed/{id}/revoke-secret",
            post(blocklist_feed_revoke_secret),
        )
}

fn data_platform_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- DataObservabilityAPI --
        .merge(crate::data_observability::store_routes::routes())
        .route(
            "/data-observability/checks/suggest",
            post(crate::data_observability::check_from_sentence::post_check_suggest),
        )
        .route(
            "/data-observability/checks/apply",
            post(crate::data_observability::check_apply::post_check_apply),
        )
        .merge(crate::data_observability::bi::routes::routes())
        .merge(crate::data_observability::lineage::routes::routes())
        // -- DataSecurityAPI --
        .merge(crate::data_security::routes::routes())
        .merge(crate::data_security::response::routes::router())
        .route(
            "/data-store-finding/{id}/occurrences",
            post(crate::data_security::telemetry::routes::finding_occurrences),
        )
        .route(
            "/data-store-finding/{id}/scrub",
            post(crate::data_security::telemetry::routes::finding_scrub),
        )
        .route(
            "/data-store-finding/{id}/scrub-impact",
            post(crate::data_security::telemetry::routes::finding_scrub_impact),
        )
        .route(
            "/data-store-finding/{id}/drop-metric",
            post(crate::data_security::telemetry::routes::finding_drop_metric),
        )
        .route(
            "/data-store-finding/{id}/drop-metric-impact",
            post(crate::data_security::telemetry::routes::finding_drop_metric_impact),
        )
        .merge(crate::data_security::issue_ai_routes::routes())
        // OneUptime AI's proposals, approved, dismissed or undone by a person.
        .route(
            "/data-security-ai-proposal/{id}/{action}",
            post(crate::data_security::ai::proposal_routes::proposal_action),
        )
        .route(
            "/data-security-actions/run",
            post(crate::data_security::actions::route::post_run_data_security_action),
        )
        // -- DataSourceAPI --
        .route("/data-source/test", post(data_source_test))
        .route("/data-source/query", post(data_source_query))
}

/// Builds all Wave 6 Security, Data Observability, Data Security, and Data Source routes.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    detection_and_case_routes()
        .merge(playbook_and_block_routes())
        .merge(data_platform_routes())
}

// ============================================================================
// SecurityCase, DetectionRule, Watchlist, Campaign & Context Handlers
// ============================================================================

pub(super) async fn enqueue_platform_worker_job(
    pool: &PgPool,
    job_name: &str,
    data: Value,
    dedup_key: Option<String>,
) {
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": job_name,
            "isScheduledRun": false,
            "dueAt": Utc::now().to_rfc3339(),
            "data": data,
        }),
    );
    job.max_attempts = QueueName::Worker.policy().retry.max_attempts;
    job.idempotency_key = dedup_key;
    if let Err(err) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::warn!(%err, job_name, "Failed to enqueue worker job from security_data handler");
    }
}

pub(super) async fn write_case_feed_pg(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    event_type: &str,
    markdown: &str,
    user_id: Option<Uuid>,
) {
    if let Err(error) = sqlx::query(
        r#"INSERT INTO "SecurityCaseFeed" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "feedInfoInMarkdown", "securityCaseFeedEventType", "displayColor", "postedAt",
               "userId", "createdByActorType"
           )
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, '#3b82f6', NOW(), $6, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .bind(markdown)
    .bind(event_type)
    .bind(user_id)
    .execute(pool)
    .await
    {
        tracing::warn!(
            %project_id,
            %case_id,
            event_type,
            %error,
            "SecurityCaseFeed: could not write feed item"
        );
    }
}

mod blocklist_feed;
mod case_ai_views;
mod case_overview;
mod case_routes;
mod data_sources_and_guards;
mod playbook_routes;

pub use blocklist_feed::{
    blocklist_source_ip_allows, hash_blocklist_secret, match_blocklist_secret, md5_hex,
    mint_blocklist_secret, parse_blocklist_feed_file, render_blocklist_feed,
    render_blocklist_feed_for_family, verify_blocklist_secret, BlocklistFeedFormat,
    ParsedBlocklistFile, SecretMatchKind, BLOCKLIST_EMPTY_IPV4_PLACEHOLDER,
    BLOCKLIST_EMPTY_IPV6_PLACEHOLDER,
};
pub(crate) use case_routes::reads_security_case;
pub use case_routes::SECURITY_CASE_EVENTS_CASE_NOT_FOUND;
pub(crate) use data_sources_and_guards::{
    DATA_OBSERVABILITY_CONNECT, DATA_OBSERVABILITY_REFUSED, DATA_SECURITY_ACTION_RUN,
    DESCRIBE_DATA_TYPE, DO_CONNECT, DO_OPERATE, DO_OPERATE_BY_KEY, DO_READ, DO_READ_BY_KEY,
    DS_AI_PROPOSAL, DS_ASSESS_EXPOSURE, DS_DROP_METRIC, DS_FIX_WITH_AI, DS_GROUP_FIX,
    DS_GROUP_FIX_PLAN, DS_OCCURRENCES, DS_OPERATE, DS_READ, DS_READ_ISSUES, DS_SCRUB, DS_SIMILAR,
    DS_WORK_ISSUES, EXPOSURE_ASSESSMENT, INCIDENT_SECURITY, SECURITY_EVENT_READ,
    SECURITY_EVENT_READER,
};

use blocklist_feed::{
    blocklist_feed_dispatch, blocklist_feed_fallback, blocklist_feed_revoke_secret,
    blocklist_feed_rotate_secret,
};
use case_routes::{
    security_case_ai_response, security_case_ai_response_approve,
    security_case_ai_response_decline, security_case_ai_response_page_now,
    security_case_ai_response_start, security_case_ai_response_take_over, security_case_ai_triage,
    security_case_ai_triage_evidence, security_case_ai_triage_start,
    security_case_declare_incident, security_case_evidence_file, security_case_overview,
};
use data_sources_and_guards::{automatic_protections, data_source_query, data_source_test};
use playbook_routes::{
    playbook_run_approval_readout, playbook_run_approve, playbook_run_reject, playbook_run_undo,
};
