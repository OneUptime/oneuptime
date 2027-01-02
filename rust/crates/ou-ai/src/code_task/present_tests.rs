//! Unit and live PostgreSQL tests covering `code_task/present.rs`.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_db_pg::{
    InteractionProps, PermissionScope, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_runbook::code_fix_log::{format_line, TaskLogSeverity};
use ou_runbook::{
    ReproductionStateMachine, RunnerSandboxConfig, RunnerSandboxDriver, SecretRedactor,
    WorkingCopy, WorkspaceToolRuntime,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn pg_row(entries: &[(&str, Value)]) -> PgRow {
    entries
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

#[test]
fn covers_step_parsing_prefix_stripping_truthiness_and_context_items() {
    // Prefix stripping edge cases: pure bracket, >120 bracket, multiple prefixes.
    assert_eq!(strip_log_prefix("[just-a-tag]"), "");
    let long_tag = format!("[{}] hello", "a".repeat(130));
    assert_eq!(strip_log_prefix(&long_tag), long_tag);
    assert_eq!(strip_log_prefix("[a] [b] [c] [d] [e] hi"), "[e] hi");
    assert_eq!(before_last_parenthesis("plain"), "plain");
    assert_eq!(before_last_parenthesis(" (only)"), "(only)");
    assert_eq!(unquote("\"quoted\""), "quoted");
    assert_eq!(unquote("plain"), "plain");

    // is_truthy across every JSON variant.
    assert!(!is_truthy(&Value::Null));
    assert!(!is_truthy(&json!(false)));
    assert!(is_truthy(&json!(true)));
    assert!(!is_truthy(&json!(0)));
    assert!(is_truthy(&json!(3)));
    assert!(!is_truthy(&json!("")));
    assert!(is_truthy(&json!("x")));
    assert!(is_truthy(&json!([])));
    assert!(is_truthy(&json!({})));

    // context_item_json copies truthy keys and hours, skips falsy.
    let item = context_item_json(&json!({
        "type": "Trace",
        "label": "Slow trace",
        "traceId": "abc123",
        "path": "",
        "hours": 24,
        "snapshot": "hidden"
    }));
    assert_eq!(item["type"], json!("Trace"));
    assert_eq!(item["traceId"], json!("abc123"));
    assert_eq!(item["hours"], json!(24));
    assert!(item.get("path").is_none());
    assert!(item.get("snapshot").is_none());

    // read_request: empty message -> None, invalid baseBranch stripped, valid kept.
    assert!(read_request(Some(&json!({ "request": { "message": "   " } }))).is_none());
    let req = read_request(Some(&json!({
        "request": {
            "message": "Fix bug",
            "context": [{ "type": "Note", "label": "N", "text": "body" }],
            "baseBranch": "release/v1"
        }
    })));
    assert_eq!(
        req.as_ref().and_then(|r| r.base_branch.as_deref()),
        Some("release/v1")
    );
    let bad_branch = read_request(Some(&json!({
        "request": { "message": "Fix bug", "baseBranch": "bad..branch" }
    })));
    assert_eq!(bad_branch.and_then(|r| r.base_branch), None);

    // Every tool narration kind + ActionExecuted + non-ProgressLog + error severity noise + fallback.
    let now = Utc::now();
    let ev = |seq: i64, etype: &str, tool: Option<&str>, summary: Value| Event {
        ai_run_id: Uuid::nil(),
        sequence: seq,
        event_type: etype.to_string(),
        tool_name: tool.map(str::to_string),
        result_summary: Some(summary),
        created_at: Some(now),
    };
    let steps = steps_from_events(&[
        ev(
            1,
            "ActionExecuted",
            Some("open_pull_request"),
            json!({ "message": "Opened #42" }),
        ),
        ev(
            2,
            "ToolCalled",
            Some("read_file"),
            json!({ "message": "ignored" }),
        ),
        ev(
            3,
            "ProgressLog",
            None,
            json!({ "message": "[only-prefix]" }),
        ),
        ev(
            4,
            "ProgressLog",
            None,
            json!({ "message": "Starting build", "severity": "error" }),
        ),
        ev(
            5,
            "ProgressLog",
            Some("edit_file"),
            json!({ "message": "edited src/a.ts (3 lines)" }),
        ),
        ev(
            6,
            "ProgressLog",
            Some("find_files"),
            json!({ "message": "searched file names for \"*.rs\"" }),
        ),
        ev(
            7,
            "ProgressLog",
            Some("git"),
            json!({ "message": "ran git fetch origin (timed out)" }),
        ),
        ev(
            8,
            "ProgressLog",
            Some("git"),
            json!({ "message": "ran git status" }),
        ),
        ev(
            9,
            "ProgressLog",
            Some("list_directory"),
            json!({ "message": "listed src/" }),
        ),
        ev(
            10,
            "ProgressLog",
            Some("run_command"),
            json!({ "message": "ran cargo test (exit 0)" }),
        ),
        ev(
            11,
            "ProgressLog",
            Some("custom_tool"),
            json!({ "message": "refused by policy" }),
        ),
        ev(
            12,
            "ProgressLog",
            Some("read_file"),
            json!({ "message": "read_file failed" }),
        ),
    ]);
    assert_eq!(steps.len(), 10);
    assert_eq!(steps[0]["kind"], json!("PullRequest"));
    assert_eq!(steps[1]["kind"], json!("Note"));
    assert_eq!(steps[1]["isError"], json!(true));
    assert_eq!(steps[2]["kind"], json!("Edited"));
    assert_eq!(steps[2]["subject"], json!("src/a.ts"));
    assert_eq!(steps[3]["kind"], json!("Searched"));
    assert_eq!(steps[3]["subject"], json!("*.rs"));
    assert_eq!(steps[4]["kind"], json!("Ran"));
    assert_eq!(steps[4]["subject"], json!("git fetch origin"));
    assert_eq!(steps[4]["isError"], json!(true));
    assert_eq!(steps[5]["subject"], json!("git status"));
    assert_eq!(steps[5]["isError"], json!(false));
    assert_eq!(steps[6]["kind"], json!("Listed"));
    assert_eq!(steps[7]["kind"], json!("Ran"));
    assert_eq!(steps[7]["subject"], json!("cargo test"));
    assert_eq!(steps[8]["kind"], json!("Note"));
    assert_eq!(steps[8]["isError"], json!(true));
    assert_eq!(steps[9]["isError"], json!(true));

    // cut truncation
    assert_eq!(cut("abcdef", 4), "abc…");
}

#[test]
fn covers_pull_request_production_report_change_stats_summary_and_turn_json() {
    let now = Utc::now();
    let pr_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let pr = PullRequest {
        id: pr_id,
        ai_run_id: Some(Uuid::new_v4()),
        code_repository_id: Some(repo_id),
        state: Some("merged".to_string()),
        number: Some(42),
        url: Some("https://github.com/acme/api/pull/42".to_string()),
        title: Some("Fix timeout".to_string()),
        head_ref_name: Some("fix/timeout".to_string()),
        merge_commit_sha: Some("abcdef1234567".to_string()),
        production_status: Some("Regressed".to_string()),
        production_check: Some("Performance".to_string()),
        production_summary: Some("p99 rose".to_string()),
        production_status_at: Some(now),
        deployed_at: Some(now - Duration::hours(2)),
        deployed_version: Some("v2.0.0".to_string()),
        deployed_commit_sha: Some("abcdef1234567".to_string()),
        production_baseline: Some(json!({
            "revert": {
                "pullRequestUrl": "https://github.com/acme/api/pull/43",
                "aiRunId": "run-rev-1"
            },
            "round2FollowUp": {
                "aiRunId": "run-r2-1"
            }
        })),
    };
    let pr_val = pull_request_json(&pr);
    assert_eq!(pr_val["number"], json!(42));
    assert_eq!(pr_val["branch"], json!("fix/timeout"));
    assert_eq!(pr_val["production"]["check"], json!("Performance"));
    assert_eq!(pr_val["production"]["summary"], json!("p99 rose"));
    assert_eq!(pr_val["production"]["deployedVersion"], json!("v2.0.0"));
    assert_eq!(
        pr_val["production"]["deployedCommitSha"],
        json!("abcdef1234567")
    );
    assert_eq!(
        pr_val["production"]["revertPullRequestUrl"],
        json!("https://github.com/acme/api/pull/43")
    );
    assert_eq!(pr_val["production"]["round2AiRunId"], json!("run-r2-1"));

    // Invalid check returns None from production_report.
    let bad_pr = PullRequest {
        production_check: Some("UnknownCheck".to_string()),
        ..pr.clone()
    };
    assert!(production_report(&bad_pr).is_none());

    // shown_pull_request picks open PR over merged PR.
    let open_pr = PullRequest {
        state: Some("open".to_string()),
        number: Some(44),
        ..PullRequest::default()
    };
    assert_eq!(
        shown_pull_request(&[pr.clone(), open_pr.clone()]).and_then(|p| p.number),
        Some(44)
    );
    assert_eq!(
        shown_pull_request(std::slice::from_ref(&pr)).and_then(|p| p.number),
        Some(42)
    );
    assert!(shown_pull_request(&[]).is_none());

    // change_stats counts unique paths, ignores negative/invalid numbers and missing paths.
    let o1 = json!({
        "filesChanged": [
            { "path": "src/a.ts", "additions": 10, "deletions": 2 },
            { "path": "src/a.ts", "additions": 5, "deletions": -3 },
            { "additions": 99 }
        ]
    });
    let o2 = json!({ "notFiles": true });
    let stats = change_stats([Some(&o1), Some(&o2), None].into_iter());
    assert_eq!(
        stats.as_ref().map(change_stats_json),
        Some(json!({ "files": 1, "additions": 15, "deletions": 2 }))
    );
    assert!(change_stats([Some(&o2)].into_iter()).is_none());

    // summary_json & turn_json with all optional fields populated.
    let user_id = Uuid::new_v4();
    let task_id = Uuid::new_v4();
    let reply_id = Uuid::new_v4();
    let task = Turn {
        id: task_id,
        code_fix_task_type: Some("CodeRequest".to_string()),
        code_repository_id: Some(repo_id),
        task_number: Some(7),
        title: None,
        status: Some("Completed".to_string()),
        user_id: Some(user_id),
        created_at: Some(now - Duration::hours(2)),
        started_at: Some(now - Duration::hours(2)),
        completed_at: Some(now - Duration::hours(1)),
        task_context: Some(json!({
            "request": {
                "message": "Fix payment retries",
                "context": [{ "type": "Note", "label": "Info", "text": "details" }],
                "baseBranch": "main"
            }
        })),
        task_outcome: Some(json!({ "summary": "Fixed retries" })),
        code_changes: Some(json!({ "files": [{ "path": "src/pay.ts" }] })),
        ..Turn::default()
    };
    let latest = Turn {
        id: reply_id,
        code_task_id: Some(task_id),
        code_fix_task_type: Some("CodeRequest".to_string()),
        status: Some("Error".to_string()),
        error_message: Some("Build failed".to_string()),
        auto_retry_count: Some(1),
        next_attempt_at: Some(now + Duration::minutes(5)),
        retry_reason: Some("rate limit 429".to_string()),
        started_at: Some(now - Duration::minutes(10)),
        completed_at: Some(now - Duration::minutes(5)),
        ..Turn::default()
    };
    let mut people = HashMap::new();
    people.insert(user_id, "Ada".to_string());
    let activity = last_activity(&task, [latest.started_at, latest.completed_at].into_iter());
    assert_eq!(activity, latest.completed_at.unwrap_or(now));

    let origin_val = json!({ "type": "Insight", "label": "Slow query" });
    let summary = summary_json(SummaryFacts {
        task: &task,
        latest: &latest,
        turn_count: 2,
        last_activity_at: activity,
        pull_request: Some(&pr),
        changes: stats,
        last_reply: Some("  Fixed retries  ".to_string()),
        origin: origin_val.clone(),
        requested_by: Some(person_json(user_id, "Ada")),
    });
    assert_eq!(summary["title"], json!("Slow query"));
    assert_eq!(summary["taskNumber"], json!(7));
    assert_eq!(summary["latestRecipe"], json!("CodeRequest"));
    assert_eq!(summary["errorMessage"], json!("Build failed"));
    assert_eq!(summary["latestReply"], json!("Fixed retries"));
    assert!(summary.contains_key("pullRequest"));
    assert!(summary.contains_key("changes"));
    assert!(summary.contains_key("startedAt"));
    assert!(summary.contains_key("completedAt"));

    let turn_val = turn_json(TurnFacts {
        turn: &task,
        is_first: true,
        origin: Some(&origin_val),
        people: &people,
        pull_requests: vec![&pr],
        events: &[],
        can_see_changes: true,
    });
    assert_eq!(turn_val["request"]["baseBranch"], json!("main"));
    assert_eq!(turn_val["origin"]["type"], json!("Insight"));
    assert!(turn_val.get("changes").is_some());
    assert!(turn_val.get("outcome").is_some());
    assert_eq!(turn_val["requestedBy"]["name"], json!("Ada"));

    let non_req_turn = turn_json(TurnFacts {
        turn: &Turn {
            code_fix_task_type: Some("FixException".to_string()),
            error_message: Some("boom".to_string()),
            status: Some("Queued".to_string()),
            auto_retry_count: Some(1),
            next_attempt_at: Some(now + Duration::minutes(1)),
            retry_reason: Some("503 overloaded".to_string()),
            ..Turn::default()
        },
        is_first: true,
        origin: Some(&origin_val),
        people: &people,
        pull_requests: Vec::new(),
        events: &[],
        can_see_changes: false,
    });
    assert_eq!(non_req_turn["origin"]["type"], json!("Insight"));
    assert_eq!(non_req_turn["errorMessage"], json!("boom"));
    assert!(non_req_turn.get("retry").is_some());

    // work_milliseconds sums positive durations only.
    assert_eq!(work_milliseconds(&[task, latest]), 3_900_000);
}

#[test]
fn covers_all_describe_origin_variants_and_context_parsers() {
    let mut subjects = Subjects::default();
    let insight_id = Uuid::new_v4();
    let sec_id = Uuid::new_v4();
    let exc_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let issue_uuid = Uuid::new_v4();

    subjects.insights.insert(
        insight_id,
        pg_row(&[
            ("title", json!("Slow DB query")),
            ("insightType", json!("TraceSlowOperation")),
        ]),
    );
    subjects.security_cases.insert(
        sec_id,
        pg_row(&[
            ("caseNumberWithPrefix", json!("SEC-12")),
            ("title", json!("Leaked secret")),
        ]),
    );
    subjects.exceptions.insert(
        exc_id,
        pg_row(&[
            ("exceptionType", json!("TypeError")),
            ("message", json!("cannot read property")),
        ]),
    );
    subjects.incidents.insert(
        inc_id,
        pg_row(&[("incidentNumber", json!(45)), ("title", json!("API down"))]),
    );
    subjects.alerts.insert(
        alert_id,
        pg_row(&[("alertNumber", json!("9")), ("title", json!(""))]),
    );
    assert!(subjects.insight(insight_id).is_some());

    // numbered & describe_exception edge cases
    assert_eq!(
        numbered(&pg_row(&[("title", json!("Only title"))]), "x", "y"),
        "Only title"
    );
    assert_eq!(
        describe_exception(&pg_row(&[("exceptionType", json!("Boom"))])),
        "Boom"
    );
    assert_eq!(
        describe_exception(&pg_row(&[("message", json!("only msg"))])),
        "only msg"
    );

    // 1. Insight started by OneUptime
    let t_insight = Turn {
        code_fix_task_type: Some("CodeRequest".to_string()),
        triggered_by_ai_insight_id: Some(insight_id),
        user_id: None,
        ..Turn::default()
    };
    let o = describe_origin(&t_insight, &subjects, None, None);
    assert_eq!(o["type"], json!("Insight"));
    assert_eq!(o["insightType"], json!("TraceSlowOperation"));

    // 2. CodeRequest SecurityCase (no user) and Request (with user)
    let t_sec_req = Turn {
        code_fix_task_type: Some("CodeRequest".to_string()),
        triggered_by_security_case_id: Some(sec_id),
        user_id: None,
        ..Turn::default()
    };
    assert_eq!(
        describe_origin(&t_sec_req, &subjects, None, None)["label"],
        json!("SEC-12: Leaked secret")
    );
    let t_req = Turn {
        code_fix_task_type: Some("CodeRequest".to_string()),
        user_id: Some(Uuid::new_v4()),
        ..Turn::default()
    };
    assert_eq!(
        describe_origin(&t_req, &subjects, None, Some("Ada")),
        json!({ "type": "Request", "label": "Ada" })
    );

    // 3. GitHub PR & GitHub Issue (with URI encoding)
    let gh_pr_ctx = json!({
        "github": {
            "codeRepositoryId": "r1",
            "installationId": "123",
            "organizationName": "acme corp",
            "repositoryName": "api",
            "commandType": "review",
            "pullRequestNumber": 77
        }
    });
    let o = describe_origin(&Turn::default(), &subjects, Some(&gh_pr_ctx), None);
    assert_eq!(o["type"], json!("GitHubPullRequest"));
    assert_eq!(
        o["url"],
        json!("https://github.com/acme%20corp/api/pull/77")
    );

    let gh_issue_ctx = json!({
        "github": {
            "codeRepositoryId": "r1",
            "installationId": "123",
            "organizationName": "acme",
            "repositoryName": "api",
            "commandType": "fix",
            "issueNumber": 19
        }
    });
    let o = describe_origin(&Turn::default(), &subjects, Some(&gh_issue_ctx), None);
    assert_eq!(o["type"], json!("GitHubIssue"));
    assert_eq!(o["url"], json!("https://github.com/acme/api/issues/19"));

    // Invalid github context (both numbers or blank key)
    assert!(read_github_context(Some(&json!({
        "github": {
            "codeRepositoryId": " ",
            "installationId": "1",
            "organizationName": "a",
            "repositoryName": "b",
            "commandType": "fix",
            "issueNumber": 1
        }
    })))
    .is_none());
    assert!(read_github_context(Some(&json!({
        "github": {
            "codeRepositoryId": "r",
            "installationId": "1",
            "organizationName": "a",
            "repositoryName": "b",
            "commandType": "fix",
            "issueNumber": 1,
            "pullRequestNumber": 2
        }
    })))
    .is_none());

    // 4. GitLab & Forgejo codeHostPullRequest
    let gl_ctx = json!({
        "codeHostPullRequest": {
            "codeRepositoryId": "r1",
            "provider": "GitLab",
            "pullRequestNumber": 15,
            "pullRequestUrl": "https://gitlab.example/acme/api/-/merge_requests/15"
        }
    });
    let o = describe_origin(&Turn::default(), &subjects, Some(&gl_ctx), None);
    assert_eq!(o["type"], json!("GitLabMergeRequest"));
    assert_eq!(o["label"], json!("!15"));
    assert!(o.get("url").is_some());

    let fj_ctx = json!({
        "codeHostPullRequest": {
            "codeRepositoryId": "r1",
            "provider": "Forgejo",
            "pullRequestNumber": 22
        }
    });
    let o = describe_origin(&Turn::default(), &subjects, Some(&fj_ctx), None);
    assert_eq!(o["type"], json!("CodeHostPullRequest"));
    assert_eq!(o["label"], json!("#22"));

    assert!(read_code_host_pull_request(Some(&json!({
        "codeHostPullRequest": { "codeRepositoryId": " ", "provider": "GitLab", "pullRequestNumber": 1 }
    })))
    .is_none());
    assert!(read_code_host_pull_request(Some(&json!({
        "codeHostPullRequest": { "codeRepositoryId": "r1", "provider": "GitHub", "pullRequestNumber": 1 }
    })))
    .is_none());

    // 5. SecurityCase, Exception, Incident, Alert
    let t_sec = Turn {
        triggered_by_security_case_id: Some(sec_id),
        ..Turn::default()
    };
    assert_eq!(
        describe_origin(&t_sec, &subjects, None, None)["type"],
        json!("SecurityCase")
    );
    let t_exc = Turn {
        triggered_by_telemetry_exception_id: Some(exc_id),
        ..Turn::default()
    };
    assert_eq!(
        describe_origin(&t_exc, &subjects, None, None)["label"],
        json!("TypeError: cannot read property")
    );
    let t_inc = Turn {
        triggered_by_incident_id: Some(inc_id),
        ..Turn::default()
    };
    assert_eq!(
        describe_origin(&t_inc, &subjects, None, None)["label"],
        json!("#45: API down")
    );
    let t_alert = Turn {
        triggered_by_alert_id: Some(alert_id),
        ..Turn::default()
    };
    assert_eq!(
        describe_origin(&t_alert, &subjects, None, None)["label"],
        json!("#9")
    );

    // 6. infrastructureFix, telemetryLeakFix, costOptimizationFix, llmQualityFix, traceId, telemetryServiceId, fallback Insight, Unknown
    let infra_ctx = json!({
        "infrastructureFix": {
            "groupId": "grp-1",
            "request": "Enable encryption",
            "stores": [{ "name": "prod-s3", "issueId": "i1" }]
        }
    });
    let o = describe_origin(&Turn::default(), &subjects, Some(&infra_ctx), None);
    assert_eq!(o["type"], json!("DataSecurityIssueGroup"));
    assert_eq!(o["label"], json!("Fix the cause of Data Security issues"));

    let leak_ctx = json!({
        "telemetryLeakFix": {
            "serviceId": svc_id.to_string(),
            "request": "Stop logging email",
            "leaks": [{ "issueId": issue_uuid.to_string() }]
        }
    });
    let o = describe_origin(&Turn::default(), &subjects, Some(&leak_ctx), None);
    assert_eq!(o["type"], json!("DataSecurityTelemetryLeaks"));
    assert_eq!(o["recordId"], json!(issue_uuid.to_string()));

    let cost_svc_ctx = json!({
        "costOptimizationFix": {
            "targetKind": "KubernetesWorkload",
            "serviceId": svc_id.to_string(),
            "serviceName": "checkout",
            "resourceName": "checkout-deploy",
            "request": "Right-size pod",
            "sizing": { "cpu": "500m" }
        }
    });
    assert_eq!(
        describe_origin(&Turn::default(), &subjects, Some(&cost_svc_ctx), None)["type"],
        json!("Service")
    );
    let cost_unknown_ctx = json!({
        "costOptimizationFix": {
            "targetKind": "CloudResource",
            "resourceName": "rds-main",
            "request": "Downsize",
            "sizing": {}
        }
    });
    assert_eq!(
        describe_origin(&Turn::default(), &subjects, Some(&cost_unknown_ctx), None)["type"],
        json!("Unknown")
    );

    let llm_svc_ctx = json!({
        "llmQualityFix": {
            "privacyRedacted": true,
            "primaryFailureMode": "ToolLoop",
            "serviceId": svc_id.to_string(),
            "serviceName": "support-bot",
            "request": "Fix loop",
            "clusters": [{}]
        }
    });
    assert_eq!(
        describe_origin(&Turn::default(), &subjects, Some(&llm_svc_ctx), None)["type"],
        json!("Service")
    );
    let llm_unknown_ctx = json!({
        "llmQualityFix": {
            "privacyRedacted": true,
            "primaryFailureMode": "ToolLoop",
            "request": "Fix loop",
            "clusters": [{}]
        }
    });
    let o = describe_origin(&Turn::default(), &subjects, Some(&llm_unknown_ctx), None);
    assert_eq!(o["type"], json!("Unknown"));
    assert_eq!(o["label"], json!("AI quality fix"));

    let trace_ctx = json!({ "traceId": "deadbeef1234", "serviceName": "api" });
    assert_eq!(
        describe_origin(&Turn::default(), &subjects, Some(&trace_ctx), None)["type"],
        json!("Trace")
    );
    let svc_ctx = json!({ "telemetryServiceId": svc_id.to_string(), "serviceName": "api" });
    assert_eq!(
        describe_origin(&Turn::default(), &subjects, Some(&svc_ctx), None)["type"],
        json!("Service")
    );
    let fallback_ins = Turn {
        code_fix_task_type: Some("FixPerformance".to_string()),
        triggered_by_ai_insight_id: Some(insight_id),
        ..Turn::default()
    };
    let o = describe_origin(&fallback_ins, &subjects, None, None);
    assert_eq!(o["type"], json!("Insight"));
    assert_eq!(o["insightType"], json!("TraceSlowOperation"));
    assert_eq!(
        describe_origin(&Turn::default(), &subjects, None, None)["type"],
        json!("Unknown")
    );
}

#[tokio::test]
async fn load_subjects_and_keep_reviews_for_reader_work_against_postgres() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "present-tests".to_string(),
            ..PgServiceConfig::default()
        },
    );
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;

    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("checkout-{svc_id}"))
    .execute(&pool)
    .await?;

    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "message", "exceptionType", "fingerprint")
           VALUES ($1, 1, $2, $3, 'null ptr', 'TypeError', 'fp-present-1')"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{inc_state_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev 1', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{inc_sev_id}"))
    .execute(&pool)
    .await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber",
               "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Checkout outage', $3, 12, $4, $5)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{inc_id}"))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    let insight_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
               "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'TraceSlowOperation', 'ActionRequired', 'High', $3,
               'Slow checkout', 'Detail', NOW(), NOW())"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(format!("fp-{insight_id}"))
    .execute(&pool)
    .await?;

    let run = Turn {
        id: Uuid::new_v4(),
        code_fix_task_type: Some("CodeRequest".to_string()),
        triggered_by_telemetry_exception_id: Some(exc_id),
        triggered_by_incident_id: Some(inc_id),
        triggered_by_ai_insight_id: Some(insight_id),
        ..Turn::default()
    };
    let loaded = load_subjects(&db, project_id, &[&run], &InteractionProps::root()).await;
    assert!(loaded.exceptions.contains_key(&exc_id));
    assert!(loaded.incidents.contains_key(&inc_id));
    assert!(loaded.insight(insight_id).is_some());

    // keep_reviews_for_reader: no-review turn is untouched; review turn keeps readable incidents for root and filters for unpermitted reader.
    let mut plain_turn = Turn::default();
    keep_reviews_for_reader(
        &db,
        project_id,
        &mut [&mut plain_turn],
        None,
        &InteractionProps::root(),
    )
    .await;

    let review_payload = json!({
        "summary": "Review",
        "productionReview": {
            "incidents": {
                "total": 1,
                "open": 1,
                "items": [{
                    "incidentId": inc_id.to_string(),
                    "label": "INC-12",
                    "isOpen": true,
                    "declaredAt": "2026-10-22T09:00:00.000Z"
                }]
            },
            "sensitiveData": {
                "points": [{
                    "key": "k1",
                    "production": { "maskedAtIngestBy": "rule-1" }
                }]
            }
        }
    });
    let mut root_turn = Turn {
        task_outcome: Some(review_payload.clone()),
        ..Turn::default()
    };
    keep_reviews_for_reader(
        &db,
        project_id,
        &mut [&mut root_turn],
        None,
        &InteractionProps::root(),
    )
    .await;
    assert_eq!(
        root_turn
            .task_outcome
            .as_ref()
            .and_then(|v| v["productionReview"]["incidents"]["items"].as_array())
            .map(Vec::len),
        Some(1)
    );
    assert!(root_turn
        .task_outcome
        .as_ref()
        .is_some_and(|v| v["productionReview"]["sensitiveData"]["points"][0]
            .get("production")
            .is_some()));

    // Non-root caller with no permissions: incident & Data Security production metadata are filtered out!
    let restricted_props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::default()
    };
    let mut restricted_turn = Turn {
        task_outcome: Some(review_payload),
        ..Turn::default()
    };
    keep_reviews_for_reader(
        &db,
        project_id,
        &mut [&mut restricted_turn],
        None,
        &restricted_props,
    )
    .await;
    assert_eq!(
        restricted_turn
            .task_outcome
            .as_ref()
            .and_then(|v| v["productionReview"]["incidents"]["items"].as_array())
            .map(Vec::len),
        Some(0)
    );
    assert!(restricted_turn
        .task_outcome
        .as_ref()
        .is_some_and(|v| v["productionReview"]["sensitiveData"]["points"][0]
            .get("production")
            .is_none()));

    Ok(())
}

/// What production knows of a review's Sensitive data points may come from any finding of Data
/// Security, so it is shown to who reads them all, and not to who reads those of some stores.
#[tokio::test]
async fn what_production_knows_is_for_readers_of_every_data_security_finding() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    );
    let project_id = Uuid::new_v4();
    let read = "ReadDataStoreFinding";
    let (every, label) = (UserPermission::allow(read), Uuid::new_v4().to_string());
    for (permissions, is_shown) in [
        (vec![every.clone()], true),
        (vec![UserPermission::allow("SecurityViewer")], true),
        (vec![every.clone().with_labels([label.clone()])], false),
        (
            vec![
                every.clone(),
                UserPermission::block(read).with_labels([label]),
            ],
            false,
        ),
        (vec![every.with_scope(PermissionScope::Owned)], false),
        (vec![UserPermission::allow("ReadDataStore")], false),
        (Vec::new(), false),
    ] {
        let held = UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        };
        let props = InteractionProps {
            tenant_id: Some(project_id.to_string()),
            user_id: Some(Uuid::new_v4().to_string()),
            user_tenant_access_permission: HashMap::from([(project_id.to_string(), held.clone())]),
            ..InteractionProps::default()
        };
        let point = json!({ "key": "k1", "production": { "maskedAtIngestBy": "rule-1" } });
        let review = json!({ "productionReview": { "sensitiveData": { "points": [point] } } });
        let mut turn = Turn {
            task_outcome: Some(review),
            ..Turn::default()
        };
        keep_reviews_for_reader(&db, project_id, &mut [&mut turn], None, &props).await;
        let outcome = turn.task_outcome.unwrap_or_default();
        let point = &outcome["productionReview"]["sensitiveData"]["points"][0];
        assert_eq!(point["key"], json!("k1"), "{outcome}");
        assert_eq!(point.get("production").is_some(), is_shown, "{held:?}");
    }
    Ok(())
}

/// How the page draws a line of the Runner's log on a call of `tool`: its kind, its subject and
/// whether it is an error.
fn drawn(tool: &str, says: &str) -> Value {
    let message = format_line(TaskLogSeverity::Information, "Fix Exception", says);
    let steps = steps_from_events(&[Event {
        ai_run_id: Uuid::nil(),
        sequence: 1,
        event_type: "ProgressLog".to_string(),
        tool_name: Some(tool.to_string()),
        result_summary: Some(json!({ "message": message })),
        created_at: None,
    }]);
    steps
        .iter()
        .map(|step| json!([step["kind"], step["subject"], step["isError"]]))
        .collect()
}

/// The Runner's own tools run here, so its words and the page's reading of them stay together.
#[tokio::test]
async fn what_the_runners_tools_did_is_drawn_as_the_steps_of_the_task() -> TestResult {
    let folder = TempDir::new()?;
    std::fs::create_dir(folder.path().join("src"))?;
    std::fs::write(
        folder.path().join("src/total.ts"),
        "const total = 1;\nexport { total };\n",
    )?;
    let mut tools = WorkspaceToolRuntime::new(
        WorkingCopy::open(folder.path()).await?,
        RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        Arc::new(SecretRedactor::new()),
    )?;
    let mut reproduction = ReproductionStateMachine::new(false);
    let file = "src/total.ts";
    let plan = json!([{ "step": "Correct the failed login", "status": "in_progress" }]);
    for (tool, arguments, step) in [
        (
            "read_file",
            json!({ "path": file }),
            json!(["Read", file, false]),
        ),
        (
            "read_file",
            json!({ "path": file, "end_line": 1 }),
            json!(["Read", "src/total.ts:1-1", false]),
        ),
        (
            "edit_file",
            json!({ "path": file, "old_text": "1", "new_text": "2" }),
            json!(["Edited", file, false]),
        ),
        (
            "write_file",
            json!({ "path": "docs/why (old).md", "content": "Why" }),
            json!(["Edited", "docs/why (old).md", false]),
        ),
        (
            "list_directory",
            json!({ "path": "src" }),
            json!(["Listed", "src", false]),
        ),
        (
            "find_files",
            json!({ "pattern": "*.ts" }),
            json!(["Searched", "*.ts", false]),
        ),
        (
            "search_files",
            json!({ "pattern": "login failed" }),
            json!(["Searched", "login failed", false]),
        ),
        (
            "git",
            json!({ "action": "show", "revision": "nowhere" }),
            json!(["Ran", "git show nowhere", true]),
        ),
        (
            "run_command",
            json!({ "command": "exit 1" }),
            json!(["Ran", "exit 1", false]),
        ),
        (
            "update_plan",
            json!({ "plan": plan }),
            json!([
                "Note",
                "updated the plan: 0 of 1 steps done; now: Correct the failed login",
                false
            ]),
        ),
        (
            "read_file",
            json!({ "path": "src/gone.ts" }),
            json!(["Note", "read_file src/gone.ts failed: no such file", true]),
        ),
        (
            "delete_file",
            json!({}),
            json!(["Note", "refused delete_file: no path given", true]),
        ),
    ] {
        tools
            .execute_tool(tool, &arguments, false, &mut reproduction)
            .await;
        assert_eq!(drawn(tool, tools.narration()), json!([step]), "{tool}");
    }
    Ok(())
}

/// A Runner of an earlier build says only that a tool ran, or failed.
#[test]
fn the_steps_of_an_earlier_runner_are_drawn_as_it_told_them() {
    for (tool, says, is_error) in [
        ("read_file", "Tool read_file ran", false),
        ("run_command", "Tool run_command ran", false),
        ("run_command", "Tool run_command failed", true),
        ("query_traces", "Tool query_traces failed", true),
        ("ask_question", "asked: Which login failed?", false),
    ] {
        assert_eq!(drawn(tool, says), json!([["Note", says, is_error]]));
    }
}
