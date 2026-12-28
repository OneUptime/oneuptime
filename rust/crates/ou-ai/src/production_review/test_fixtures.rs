//! A production review as a review of a real change reads (Node's `ProductionReviewFixtures`):
//! a TypeError thrown at the line the change edits, the endpoint it serves, the function that
//! takes CPU time, an open incident, an incident whose root cause names the file, and a deploy
//! OneUptime suspects. Tests change what they test.

use super::report::{
    ProductionReviewDeployJson, ProductionReviewExceptionJson, ProductionReviewHotFunctionJson,
    ProductionReviewIncidentJson, ProductionReviewIncidentsJson, ProductionReviewOperationJson,
    ProductionReviewOperationMatch, ProductionReviewPosting, ProductionReviewPullRequestJson,
    ProductionReviewReport, ProductionReviewServiceJson, ProductionReviewTrigger,
    ProductionReviewWhere,
};

pub(crate) const REVIEWED_AT: &str = "2026-10-22T10:00:00.000Z";
pub(crate) const PROJECT_ID: &str = "3ae4c1a8-7a8b-4c4e-9a52-1d2d5e0f6a11";
pub(crate) const CHECKOUT_SERVICE_ID: &str = "8b5b7f2e-2c3d-4c6a-9e1f-5a6b7c8d9e01";
pub(crate) const EXCEPTION_ID: &str = "5f0c9e1a-1111-4b2c-8d3e-4f5a6b7c8d9e";
pub(crate) const OPEN_INCIDENT_ID: &str = "6a1d0f2b-2222-4c3d-9e4f-5a6b7c8d9e0f";
pub(crate) const NAMED_INCIDENT_ID: &str = "7b2e1a3c-3333-4d4e-8f5a-6b7c8d9e0f1a";
pub(crate) const REVIEW_URL: &str = "https://oneuptime.com/dashboard/3ae4c1a8-7a8b-4c4e-9a52-1d2d5e0f6a11/code/tasks/7c1d2e3f-0000-4000-8000-000000000001";

pub(crate) fn empty_report() -> ProductionReviewReport {
    ProductionReviewReport {
        pull_request: ProductionReviewPullRequestJson {
            number: 42,
            title: "fix: guard the card before charging".to_string(),
            url: "https://github.com/acme/checkout/pull/42".to_string(),
            author_login: "octo-dev".to_string(),
            head_sha: "0f1e2d3c4b5a69788796a5b4c3d2e1f009887766".to_string(),
            base_ref_name: Some("main".to_string()),
            is_from_fork: false,
            is_author_trusted: None,
        },
        reviewed_at: REVIEWED_AT.to_string(),
        trigger: ProductionReviewTrigger::PullRequestChanged,
        changed_file_count: 3,
        code_file_count: 2,
        services: vec![ProductionReviewServiceJson {
            id: CHECKOUT_SERVICE_ID.to_string(),
            name: "checkout-api".to_string(),
            request_count: Some(12431),
            p99_ms: Some(840.0),
        }],
        no_services_reason: None,
        exceptions: Vec::new(),
        operations: Vec::new(),
        hot_functions: Vec::new(),
        incidents: ProductionReviewIncidentsJson::default(),
        suspect_deploys: Vec::new(),
        suspect_commits: None,
        data_impact: None,
        sensitive_data: None,
        slo_error_budget: None,
        points: Vec::new(),
        ai_note: None,
        llm_provider: None,
        unread_sections: Vec::new(),
        posting: ProductionReviewPosting::Review,
        is_public_repository: None,
        comment_url: None,
        is_comment_refused: None,
    }
}

pub(crate) fn exception() -> ProductionReviewExceptionJson {
    ProductionReviewExceptionJson {
        exception_id: EXCEPTION_ID.to_string(),
        exception_type: "TypeError".to_string(),
        service_id: CHECKOUT_SERVICE_ID.to_string(),
        service_name: "checkout-api".to_string(),
        path: "src/billing/charge.ts".to_string(),
        line: Some(42),
        function_name: Some("chargeCard".to_string()),
        where_: ProductionReviewWhere::ChangedLine,
        occurrences: 1240,
        is_window_count: true,
        first_seen_at: Some("2026-10-20T10:00:00.000Z".to_string()),
        last_seen_at: Some("2026-10-22T08:00:00.000Z".to_string()),
        is_unhandled: true,
        is_new: true,
        suspect_commit: None,
    }
}

pub(crate) fn full_report() -> ProductionReviewReport {
    ProductionReviewReport {
        exceptions: vec![exception()],
        operations: vec![ProductionReviewOperationJson {
            name: "GET /api/orders/:id".to_string(),
            service_id: CHECKOUT_SERVICE_ID.to_string(),
            service_name: "checkout-api".to_string(),
            path: None,
            function_name: None,
            matched_by: ProductionReviewOperationMatch::Route,
            request_count: 3200,
            error_count: 13,
            p95_ms: 840.0,
        }],
        hot_functions: vec![ProductionReviewHotFunctionJson {
            function_name: "chargeCard".to_string(),
            path: "src/billing/charge.ts".to_string(),
            service_id: CHECKOUT_SERVICE_ID.to_string(),
            service_name: "checkout-api".to_string(),
            total_percent: 12.0,
            self_percent: 4.0,
            is_changed_function: true,
            profile_kind: "CPU time".to_string(),
        }],
        incidents: ProductionReviewIncidentsJson {
            total: 4,
            open: 1,
            items: vec![
                ProductionReviewIncidentJson {
                    incident_id: OPEN_INCIDENT_ID.to_string(),
                    label: "INC-45".to_string(),
                    severity: Some("Critical".to_string()),
                    state: Some("Investigating".to_string()),
                    is_open: true,
                    declared_at: "2026-10-22T07:00:00.000Z".to_string(),
                    mentions: None,
                },
                ProductionReviewIncidentJson {
                    incident_id: NAMED_INCIDENT_ID.to_string(),
                    label: "INC-31".to_string(),
                    severity: Some("Major".to_string()),
                    state: Some("Resolved".to_string()),
                    is_open: false,
                    declared_at: "2026-10-12T10:00:00.000Z".to_string(),
                    mentions: Some("src/billing/charge.ts".to_string()),
                },
            ],
        },
        suspect_deploys: vec![ProductionReviewDeployJson {
            service_id: CHECKOUT_SERVICE_ID.to_string(),
            service_name: "checkout-api".to_string(),
            at: "2026-10-22T08:00:00.000Z".to_string(),
            version: Some("v1.4.2".to_string()),
            impact: "error rate rose from 0.2% to 2.1% after it.".to_string(),
        }],
        ..empty_report()
    }
}
