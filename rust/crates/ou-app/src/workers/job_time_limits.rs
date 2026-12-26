//! The worker ends a run when the time its job has in the catalog is up. A run that plans with
//! more is cut off in the middle, time and again (#17575, #17576). `ou-workers` has the same test
//! for the jobs it runs itself (`runs_plan_with_less_time_than_their_job_has`).

use std::time::Duration;

use ou_ai::code_fix::fix_production::verifier;
use ou_ai::llm_connections::chats::LLM_CHAT_READ_MAX_DURATION;
use ou_ai::production_review::poller::POLL_TICK_BUDGET;
use ou_ai::production_review::runner::REVIEW_TICK_BUDGET;
use ou_domain_core::cloud_reads::lanes::CLOUD_READ_DEADLINE;
use ou_domain_core::cloud_streams::reader::CLOUD_STREAM_READ_DEADLINE;
use ou_domain_core::infra_jobs::{
    alert_policies, discovered_device_age_out, discovered_inventory, site_rollups,
};
use ou_domain_core::network_import::runner::RunnerTiming;
use ou_domain_core::telemetry_ingestion_budget_metrics;
use ou_domain_platform::data_observability::collection::CLAIM_RUN_BUDGET;
use ou_domain_platform::data_security::content_scan::setup::TURN_TIME_LIMIT_IN_MINUTES;
use ou_domain_platform::security_user_erasure::findings::ERASURE_FINDINGS_SCAN_TIME_LIMIT_MS;
use ou_domain_platform::security_user_erasure::ERASURE_CHECK_ROOM_MS;
use ou_telemetry_jobs::deleted_projects;
use ou_telemetry_jobs::merge_back_splits::MERGE_BACK_SPLITS_TIME_BUDGET;
use ou_telemetry_jobs::rum::replay_budget_metrics;
use ou_telemetry_jobs::telemetry_usage::meter::METER_TELEMETRY_USAGE_DEADLINE_IN_MINUTES;
use ou_telemetry_jobs::telemetry_usage::usage_metrics;
use ou_telemetry_jobs::{container_databases, liveness_sweeps};
use ou_workers::catalog::find_job_spec;

use super::ai_executors::{AI_INSIGHT_SCAN_JOB_NAME, AI_INSIGHT_SCAN_START_RESERVE_MS};
use crate::production_reviews::{
    FIND_PULL_REQUESTS_TO_REVIEW_JOB_NAME, REVIEW_PULL_REQUESTS_JOB_NAME,
};
use crate::remediation_jobs;

fn seconds(count: i64) -> Duration {
    Duration::from_secs(count.unsigned_abs())
}

/// The share of a sweep's minutes in which it starts work.
fn share_of(minutes: i64, percent: i64) -> Duration {
    seconds(minutes * 60 * percent / 100)
}

/// What a run starts no more work after, or what it asks to have left before it goes on.
fn planned_times() -> Vec<(&'static str, Duration)> {
    let erasure_room = Duration::from_millis(ERASURE_CHECK_ROOM_MS.unsigned_abs());
    let erasure_findings = Duration::from_millis(ERASURE_FINDINGS_SCAN_TIME_LIMIT_MS);
    let content_turn = seconds(TURN_TIME_LIMIT_IN_MINUTES * 60);
    let site_rollups = share_of(
        site_rollups::SWEEP_TIMEOUT_MINUTES,
        site_rollups::SOFT_BUDGET_SHARE_PERCENT,
    );
    let policies = share_of(
        alert_policies::SWEEP_TIMEOUT_MINUTES,
        alert_policies::SOFT_BUDGET_SHARE_PERCENT,
    );
    let age_out = discovered_device_age_out::age_out_time_budget().num_seconds();
    vec![
        (
            "AI:EvaluateAdaptiveAutonomy",
            Duration::from_millis(remediation_jobs::START_RESERVE_MS),
        ),
        (FIND_PULL_REQUESTS_TO_REVIEW_JOB_NAME, POLL_TICK_BUDGET),
        (REVIEW_PULL_REQUESTS_JOB_NAME, REVIEW_TICK_BUDGET),
        ("AIAgent:VerifyFixesInProduction", verifier::RUN_TIME_BUDGET),
        (
            AI_INSIGHT_SCAN_JOB_NAME,
            Duration::from_millis(AI_INSIGHT_SCAN_START_RESERVE_MS),
        ),
        ("CloudConnection:Read", CLOUD_READ_DEADLINE),
        ("CloudStream:ReadEventHubs", CLOUD_STREAM_READ_DEADLINE),
        ("DataObservability:CollectDueStores", CLAIM_RUN_BUDGET),
        ("DataSecurity:ReadConnection", content_turn),
        ("DataSecurity:ScanProjectTelemetry", content_turn),
        ("DataSecurity:ScanStore", content_turn),
        (
            liveness_sweeps::DISCOVER_CONTAINER_DATABASES_JOB,
            container_databases::RUN_BUDGET,
        ),
        (
            deleted_projects::DELETE_TELEMETRY_OF_DELETED_PROJECTS,
            deleted_projects::RUN_BUDGET,
        ),
        (
            "LlmObservability:PullConnection",
            LLM_CHAT_READ_MAX_DURATION,
        ),
        (alert_policies::RECONCILE_POLICIES, policies),
        (
            discovered_device_age_out::AGE_OUT_DISCOVERED_DEVICES,
            seconds(age_out),
        ),
        (
            "NetworkDeviceDiscovery:RunDiscoveryImports",
            RunnerTiming::default().budget,
        ),
        (
            discovered_inventory::SYNC_DISCOVERED_DEVICE_INVENTORY,
            discovered_inventory::INVENTORY_SYNC_TIME_BUDGET,
        ),
        (site_rollups::RECOMPUTE_STALE_ROLLUPS, site_rollups),
        (
            replay_budget_metrics::PUBLISH_SESSION_REPLAY_BUDGET_METRICS,
            seconds(replay_budget_metrics::SWEEP_DEADLINE_SECONDS),
        ),
        ("SecurityEvents:EraseUsers", erasure_room),
        ("SecurityEvents:EraseUsers", erasure_findings),
        (
            "TelemetryException:MergeBackExceptionsSplitByFailedLookups",
            MERGE_BACK_SPLITS_TIME_BUDGET,
        ),
        (
            "TelemetryIngestionBudget:PublishTelemetryIngestionBudgetMetrics",
            seconds(telemetry_ingestion_budget_metrics::SWEEP_DEADLINE_SECONDS),
        ),
        (
            "TelemetryUsage:MeterTelemetryUsage",
            seconds(METER_TELEMETRY_USAGE_DEADLINE_IN_MINUTES * 60),
        ),
        (
            usage_metrics::PUBLISH_TELEMETRY_USAGE_METRICS,
            seconds(usage_metrics::SWEEP_DEADLINE_SECONDS),
        ),
    ]
}

#[test]
fn runs_plan_with_less_time_than_their_job_has() {
    for (name, planned) in planned_times() {
        let limit = find_job_spec(name, false).map(|spec| spec.timeout_ms);
        let limit = limit.map(Duration::from_millis);
        assert!(
            limit > Some(planned),
            "{name} plans with {planned:?} of {limit:?}"
        );
    }
}
