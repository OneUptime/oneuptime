//! Unit and live PostgreSQL/ClickHouse tests covering remaining uncovered branches in
//! `production_review/findings.rs`.

use std::collections::HashMap;

use chrono::{Duration, Utc};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::production_review::diff::{read_changed_code, PullRequestFileInput};
use crate::production_review::repository_profile::{
    CodeLocation, ProfiledFunction, RepositoryProductionProfile, ServiceOperation, SuspectDeploy,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_changed() -> ChangedCode {
    read_changed_code(
        &[
            PullRequestFileInput {
                filename: "services/billing/src/charge.ts".to_string(),
                previous_filename: Some("services/billing/src/legacy_charge.ts".to_string()),
                status: "modified".to_string(),
                patch: Some(
                    "@@ -10,4 +10,6 @@ export function chargeCustomer(req) {\n   const a = 1;\n-  const b = 2;\n+  const b = 3;\n+  return a + b;\n }\n@@ -40,2 +42,3 @@ export function refundOrder(id) {\n   log(id);\n+  emit(id);\n }"
                        .to_string(),
                ),
            },
            PullRequestFileInput {
                filename: "services/billing/worker.go".to_string(),
                previous_filename: None,
                status: "modified".to_string(),
                patch: Some(
                    "@@ -20,2 +20,3 @@ func processJob(ctx context.Context) {\n \twork()\n+\tdone()\n }"
                        .to_string(),
                ),
            },
            PullRequestFileInput {
                filename: "services/billing/pay.py".to_string(),
                previous_filename: None,
                status: "modified".to_string(),
                patch: Some(
                    "@@ -5,2 +5,3 @@ def run_payment(order):\n     check(order)\n+    settle(order)"
                        .to_string(),
                ),
            },
        ],
        false,
    )
}

#[test]
fn covers_resolved_frames_go_python_frames_operations_hot_functions_mentions_and_slo_json() {
    let changed = make_changed();

    // read_frame_line edge cases: Python `, line `, too far offset, and Go is_file_and_offset_only.
    assert_eq!(
        read_frame_line(
            "  File \"services/billing/pay.py\", line 6, in run_payment",
            "services/billing/pay.py"
        ),
        Some(6)
    );
    assert_eq!(
        read_frame_line(
            "  File \"services/billing/pay.py\"   extra, line 6",
            "services/billing/pay.py"
        ),
        None
    );
    assert!(is_file_and_offset_only(":21 +0x1b"));
    assert!(is_file_and_offset_only(":21"));
    assert!(!is_file_and_offset_only(":21 in someFn"));

    // match_resolved_exception_frames: resolved original path with query/hash, unresolved raw fallback, ChangedLine shortcut.
    let resolved_frames = vec![
        ResolvedStackFrame {
            file_name: String::new(),
            line_number: 0,
            column_number: None,
            function_name: String::new(),
            resolved: false,
            original_file_name: None,
            original_line_number: None,
            original_column_number: None,
            original_function_name: None,
            in_app: true,
            source_code_snippet: None,
        },
        ResolvedStackFrame {
            file_name: "dist/bundle.js".to_string(),
            line_number: 1,
            column_number: Some(120),
            function_name: "minFn".to_string(),
            resolved: true,
            original_file_name: Some("services/billing/src/charge.ts?v=1#hash".to_string()),
            original_line_number: Some(11),
            original_column_number: Some(2),
            original_function_name: Some("Billing.chargeCustomer".to_string()),
            in_app: true,
            source_code_snippet: None,
        },
    ];
    let matched = match_resolved_exception_frames(&resolved_frames, &changed);
    assert_eq!(
        matched
            .as_ref()
            .map(|m| (m.where_, m.line, m.function_name.as_deref())),
        Some((
            ProductionReviewWhere::ChangedLine,
            Some(11),
            Some("chargeCustomer")
        ))
    );
    // match_exception_frames takes ChangedLine shortcut from resolved_frames immediately.
    let via_shortcut = match_exception_frames("unrelated stack", &changed, Some(&resolved_frames));
    assert_eq!(
        via_shortcut.as_ref().map(|m| m.where_),
        Some(ProductionReviewWhere::ChangedLine)
    );

    // Unresolved frame matching by raw file_name & function_name.
    let raw_frames = vec![ResolvedStackFrame {
        file_name: "services/billing/src/charge.ts".to_string(),
        line_number: 999,
        column_number: None,
        function_name: "refundOrder".to_string(),
        resolved: false,
        original_file_name: None,
        original_line_number: None,
        original_column_number: None,
        original_function_name: None,
        in_app: true,
        source_code_snippet: None,
    }];
    let raw_match = match_resolved_exception_frames(&raw_frames, &changed);
    assert_eq!(
        raw_match
            .as_ref()
            .map(|m| (m.where_, m.function_name.as_deref())),
        Some((ProductionReviewWhere::ChangedFunction, Some("refundOrder")))
    );

    // Go stack trace (previous line has function name; current line is file:line +0x1b).
    let go_stack =
        "goroutine 1 [running]:\nmain.processJob(0x1)\n\t/app/services/billing/worker.go:55 +0x1b";
    let go_match = match_exception_frames(go_stack, &changed, None);
    assert_eq!(
        go_match
            .as_ref()
            .map(|m| (m.where_, m.function_name.as_deref())),
        Some((ProductionReviewWhere::ChangedFunction, Some("processJob")))
    );

    // Python stack trace.
    let py_stack = "Traceback (most recent call last):\n  File \"/srv/services/billing/pay.py\", line 6, in run_payment\n    settle(order)";
    let py_match = match_exception_frames(py_stack, &changed, None);
    assert_eq!(
        py_match.as_ref().map(|m| (m.where_, m.line)),
        Some((ProductionReviewWhere::ChangedLine, Some(6)))
    );

    // match_operations: CodeAttribute with empty file_path (function-only), FunctionName `.fn` and `::fn`, dedupe higher rank.
    let svc_id = Uuid::new_v4();
    let svc = ScopedService {
        id: svc_id,
        name: "billing".to_string(),
        method: "stack-trace",
        evidence: String::new(),
        path_in_repository: Some("services/billing".to_string()),
    };
    let mut services_by_id = HashMap::new();
    services_by_id.insert(svc_id, &svc);
    let profile = RepositoryProductionProfile {
        read_at: "2026-10-22T00:00:00.000Z".to_string(),
        traffic: Vec::new(),
        operations: vec![
            ServiceOperation {
                service_id: svc_id,
                name: "Billing.chargeCustomer".to_string(),
                count: 500,
                error_count: 5,
                p95_ms: 42.0,
            },
            ServiceOperation {
                service_id: svc_id,
                name: "billing::refundOrder".to_string(),
                count: 100,
                error_count: 0,
                p95_ms: 12.0,
            },
            ServiceOperation {
                service_id: Uuid::new_v4(), // unknown service ignored
                name: "Billing.chargeCustomer".to_string(),
                count: 999,
                error_count: 0,
                p95_ms: 1.0,
            },
        ],
        code_locations: vec![
            CodeLocation {
                service_id: svc_id,
                name: "Billing.chargeCustomer".to_string(),
                file_path: String::new(),
                function_name: "Billing.chargeCustomer".to_string(),
                count: 50,
            },
            CodeLocation {
                service_id: svc_id,
                name: "nonexistent".to_string(),
                file_path: "services/billing/src/charge.ts".to_string(),
                function_name: "chargeCustomer".to_string(),
                count: 10,
            },
        ],
        functions: vec![
            ProfiledFunction {
                service_id: svc_id,
                function_name: "Billing.chargeCustomer".to_string(),
                file_name: "services/billing/src/charge.ts".to_string(),
                total_percent: 25.4,
                self_percent: 12.1,
                kind: "CPU".to_string(),
            },
            // Duplicate of same (svc, path, fn) is deduplicated.
            ProfiledFunction {
                service_id: svc_id,
                function_name: "Billing.chargeCustomer".to_string(),
                file_name: "services/billing/src/charge.ts".to_string(),
                total_percent: 20.0,
                self_percent: 10.0,
                kind: "CPU".to_string(),
            },
            // Below threshold ignored.
            ProfiledFunction {
                service_id: svc_id,
                function_name: "tiny".to_string(),
                file_name: "services/billing/src/charge.ts".to_string(),
                total_percent: 0.1,
                self_percent: 0.1,
                kind: "CPU".to_string(),
            },
            // Non-changed function in changed file sorts after changed function.
            ProfiledFunction {
                service_id: svc_id,
                function_name: "otherHelper".to_string(),
                file_name: "services/billing/src/charge.ts".to_string(),
                total_percent: 40.0,
                self_percent: 30.0,
                kind: "CPU".to_string(),
            },
        ],
        suspect_deploys: vec![SuspectDeploy {
            service_id: svc_id,
            at: "2026-10-22T01:00:00.000Z".to_string(),
            version: Some("v2.3.4".to_string()),
            impact: "Error rate rose 4x".to_string(),
        }],
        unread: Vec::new(),
    };
    let ops = match_operations(&changed, &profile, &services_by_id);
    assert_eq!(ops.len(), 2);
    assert_eq!(
        ops[0].matched_by,
        ProductionReviewOperationMatch::CodeAttribute
    );
    assert_eq!(
        ops[1].matched_by,
        ProductionReviewOperationMatch::FunctionName
    );

    let hot = match_hot_functions(&changed, &profile, &services_by_id);
    assert_eq!(hot.len(), 2);
    assert!(hot[0].is_changed_function);
    assert!(!hot[1].is_changed_function);

    let deploys = pick_deploys(&profile.suspect_deploys, &[svc_id], &services_by_id);
    assert_eq!(deploys.len(), 1);
    assert_eq!(deploys[0].version.as_deref(), Some("v2.3.4"));

    // find_mention: empty, path, long filename (>=8 chars), function name (>=6 chars).
    assert_eq!(find_mention(&[None, Some("")], &changed), None);
    assert_eq!(
        find_mention(&[Some("Regression in charge.ts during retry")], &changed),
        Some("services/billing/src/charge.ts".to_string())
    );
    assert_eq!(
        find_mention(&[Some("The function refundOrder timed out")], &changed),
        Some("refundOrder()".to_string())
    );

    // build_slo_error_budget_json with frozen SLO + non-frozen burning SLO + feature PR escalation.
    let mut eval = SloErrorBudgetEvaluation::empty();
    eval.has_configured_slos = true;
    eval.evaluated_slo_count = 2;
    eval.deployments_allowed = false;
    eval.is_frozen = true;
    eval.is_burn_rate_elevated = true;
    eval.is_burn_rate_critical = true;
    eval.active_policy_tier_name = Some("Strict".to_string());
    eval.highest_burn_rate = Some(14.567);
    eval.frozen_slos = vec![EvaluatedSloSummary {
        slo_id: Uuid::new_v4().to_string(),
        slo_name: "Billing Availability".to_string(),
        service_ids: vec![svc_id.to_string()],
        deployments_allowed: false,
        is_frozen: true,
        is_burn_rate_elevated: true,
        is_burn_rate_critical: true,
        has_firing_burn_rate_rule: true,
        policy_tier_id: None,
        policy_tier_name: Some("Strict".to_string()),
        policy_tier_threshold_percentage: None,
        policy_tier_what_we_do: None,
        error_budget_remaining_percentage: Some(0.0),
        current_burn_rate: Some(14.567),
        slo_status: None,
        frozen_at: Some("2026-10-22T01:00:00.000Z".to_string()),
    }];
    eval.burning_slos = vec![EvaluatedSloSummary {
        slo_id: Uuid::new_v4().to_string(),
        slo_name: "Billing Latency".to_string(),
        service_ids: vec![Uuid::new_v4().to_string()], // unmatched service -> None
        deployments_allowed: true,
        is_frozen: false,
        is_burn_rate_elevated: true,
        is_burn_rate_critical: false,
        has_firing_burn_rate_rule: false,
        policy_tier_id: None,
        policy_tier_name: None,
        policy_tier_threshold_percentage: None,
        policy_tier_what_we_do: None,
        error_budget_remaining_percentage: Some(22.4),
        current_burn_rate: Some(4.2),
        slo_status: None,
        frozen_at: None,
    }];
    let pr_meta = PullRequestMetadata {
        title: Some("feat: add dark mode toggle".to_string()),
        branch_name: Some("feat/dark-mode".to_string()),
        labels: vec!["enhancement".to_string()],
        body: None,
    };
    let budget = build_slo_error_budget_json(
        &eval,
        &services_by_id,
        Some(&pr_meta),
        Some(ProductionReviewSloFreezeCheckEnforcement::Failure),
    );
    assert!(budget.is_frozen);
    assert!(budget.flagged_as_feature_during_freeze);
    assert_eq!(budget.escalates_check, Some(true));
    assert_eq!(
        budget.frozen_slos[0].service_name.as_deref(),
        Some("billing")
    );
    assert_eq!(budget.burning_slos.as_ref().map(Vec::len), Some(1));
    assert!(budget
        .burning_slos
        .as_ref()
        .is_some_and(|b| b[0].service_name.is_none()));
}

#[tokio::test]
async fn reads_exceptions_source_maps_and_clickhouse_occurrence_counts_live() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["ExceptionItemV3"]).await?
    else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'billing', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("billing-{svc_id}"))
    .execute(&pool)
    .await?;

    // Upload a TelemetrySourceMap row so services_with_source_maps returns svc_id!
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId",
               "serviceVersion", "bundlePath", "content", "sizeInBytes")
           VALUES ($1, 1, $2, $3, 'v1.0.0', 'dist/app.js', '{}', 2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    // Insert one active exception matching charge.ts and one archived exception (filtered out).
    let exc_id = Uuid::new_v4();
    let archived_id = Uuid::new_v4();
    let fp = "abcdef1234567890abcdef1234567890";
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "stackTrace", "fingerprint", "occuranceCount",
               "firstSeenAt", "lastSeenAt", "firstSeenInRelease", "lastSeenInRelease", "unhandled", "isArchived")
           VALUES ($1, 1, $3, $4, 'TypeError', 'card missing',
               $7, $5, 99, $6, $6, 'v1.0.0', 'v1.0.0', TRUE, FALSE),
                  ($2, 1, $3, $4, 'Error', 'archived',
               $8, 'fp-arch', 10, $6, $6, NULL, NULL, FALSE, TRUE)"#,
    )
    .bind(exc_id)
    .bind(archived_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(fp)
    .bind(now - Duration::hours(2))
    .bind("TypeError: card missing\n    at chargeCustomer (services/billing/src/charge.ts:11:3)")
    .bind("Error: archived\n    at chargeCustomer (services/billing/src/charge.ts:11:3)")
    .execute(&pool)
    .await?;

    // Insert 4 ClickHouse ExceptionItemV3 occurrences for the window count!
    let ts = (now - Duration::hours(1))
        .format("%Y-%m-%d %H:%M:%S%.9f")
        .to_string();
    let ndjson: String = (0..4)
        .map(|i| {
            format!(
                "{}\n",
                json!({
                    "projectId": project_id.to_string(),
                    "primaryEntityId": svc_id.to_string(),
                    "time": ts,
                    "exceptionType": "TypeError",
                    "message": format!("card missing {i}"),
                    "fingerprint": fp,
                })
            )
        })
        .collect();
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3Local", ndjson.as_bytes())
        .await?;

    let reads = FindingsReads::new(pool.clone(), Some(clickhouse));
    assert!(format!("{reads:?}").contains("counts_occurrences: true"));
    let changed = make_changed();
    let svc = ScopedService {
        id: svc_id,
        name: "billing".to_string(),
        method: "stack-trace",
        evidence: String::new(),
        path_in_repository: Some("services/billing".to_string()),
    };
    let mut by_id = HashMap::new();
    by_id.insert(svc_id, &svc);
    let found = reads
        .read_exceptions(project_id, &changed, &by_id, now)
        .await
        .ok_or("expected exceptions")?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].exception_id, exc_id.to_string());
    assert_eq!(found[0].occurrences, 4);
    assert!(found[0].is_window_count);
    assert!(found[0].is_unhandled);
    assert!(found[0].is_new);

    // Seed a second exception WITH firstSeenInRelease/lastSeenInRelease to exercise the
    // source-map enrich_batch path in read_exceptions (L1281-1320).
    let rel_exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "stackTrace", "fingerprint", "occuranceCount",
               "firstSeenAt", "lastSeenAt", "isResolved", "isArchived",
               "firstSeenInRelease", "lastSeenInRelease"
           ) VALUES (
               $1, $4, $4, 1, $2, $3, 'ReferenceError', 'x is not defined',
               'ReferenceError: x\n    at chargeCustomer (dist/charge.min.js:1:42)',
               'fp-release-sourcemap', 3, $4, $4, FALSE, FALSE, '1.0.0', '1.0.1'
           )"#,
    )
    .bind(rel_exc_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(now - Duration::hours(1))
    .execute(&pool)
    .await?;
    let found2 = reads
        .read_exceptions(project_id, &changed, &by_id, now)
        .await
        .ok_or("expected exceptions after release insert")?;
    assert!(!found2.is_empty());

    // Exercise attribute_suspect_commits with both an exception AND hot_functions (including empty path skipped).
    let hot_funcs = vec![
        ProductionReviewHotFunctionJson {
            service_id: svc_id.to_string(),
            service_name: "billing".to_string(),
            function_name: "chargeCustomer".to_string(),
            path: "services/billing/src/charge.ts".to_string(),
            profile_kind: "CPU".to_string(),
            total_percent: 42.0,
            self_percent: 12.0,
            is_changed_function: true,
        },
        ProductionReviewHotFunctionJson {
            service_id: svc_id.to_string(),
            service_name: "billing".to_string(),
            function_name: String::new(),
            path: String::new(),
            profile_kind: "CPU".to_string(),
            total_percent: 5.0,
            self_percent: 5.0,
            is_changed_function: false,
        },
    ];
    struct EmptyCommitReader;
    #[async_trait::async_trait]
    impl crate::suspect_commits::CommitReader for EmptyCommitReader {
        async fn compare(
            &self,
            _base: &str,
            _head: &str,
        ) -> Result<crate::suspect_commits::CommitRange, crate::suspect_commits::CommitReadError>
        {
            Ok(crate::suspect_commits::CommitRange {
                commits: Vec::new(),
                files: Vec::new(),
            })
        }
        async fn commit(
            &self,
            _sha: &str,
        ) -> Result<
            (
                crate::suspect_commits::CommitSummary,
                Vec<crate::suspect_commits::CommitFile>,
            ),
            crate::suspect_commits::CommitReadError,
        > {
            Err(crate::suspect_commits::CommitReadError::Failed(
                "not found".to_string(),
            ))
        }
        async fn pull_requests_of_commit(
            &self,
            _sha: &str,
        ) -> Result<
            Vec<crate::suspect_commits::PullRequestSummary>,
            crate::suspect_commits::CommitReadError,
        > {
            Ok(Vec::new())
        }
    }
    let mut exc_list = found2;
    let suspects = attribute_suspect_commits(
        &EmptyCommitReader,
        &mut exc_list,
        &hot_funcs,
        Some("1111111111111111111111111111111111111111"),
        Some("main"),
        now,
    )
    .await;
    assert!(suspects.is_empty());

    Ok(())
}
