//! Unit and live PostgreSQL tests covering `code_task/brief.rs`.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;
use crate::code_fix::lessons::store::LessonStore;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn covers_pure_brief_helpers_recipes_paths_working_pr_and_reply_descriptions() {
    // candidate_paths from request path/fileName, task codeLocations, and earlier turns filesChanged.
    let request = vec![
        json!({"path": "src/a.ts", "fileName": "src/b.ts", "serviceId": "svc-1"}),
        json!({"path": "", "serviceId": ""}),
    ];
    let task = Turn {
        id: Uuid::new_v4(),
        task_context: Some(json!({
            "telemetryServiceId": "svc-2",
            "codeLocations": [{"filePath": "src/c.ts"}, {"filePath": ""}]
        })),
        ..Turn::default()
    };
    let earlier = vec![Turn {
        id: Uuid::new_v4(),
        task_outcome: Some(json!({
            "filesChanged": [{"path": "src/d.ts"}, {"path": ""}]
        })),
        ..Turn::default()
    }];
    let paths = candidate_paths(&request, &task, &earlier);
    assert!(paths.contains(&"src/a.ts".to_string()));
    assert!(paths.contains(&"src/b.ts".to_string()));
    assert!(paths.contains(&"src/c.ts".to_string()));
    assert!(paths.contains(&"src/d.ts".to_string()));
    assert_eq!(service_ids(&request, &task), vec!["svc-1", "svc-2"]);

    // cut, sanitize_exception_message, sanitize_stack_trace empty & truncated.
    assert_eq!(cut("short", 10), "short");
    assert_eq!(cut("abcdef", 3), "abc\n… [truncated]");
    assert_eq!(sanitize_exception_message(""), "");
    assert_eq!(sanitize_stack_trace(""), "");

    // All describe_recipe variants.
    for (task_type, expected) in [
        (
            Some("WriteRegressionTest"),
            "write a regression test for an exception",
        ),
        (
            Some("ImproveExceptionHandling"),
            "improve how an exception is handled",
        ),
        (
            Some("ImproveInstrumentation"),
            "add the instrumentation an investigation was missing",
        ),
        (Some("ImproveLogging"), "improve a service's logging"),
        (Some("ImproveTracing"), "improve a service's tracing"),
        (Some("FixPerformance"), "fix a slow trace"),
        (Some("FixRumUx"), "fix a frontend UX regression"),
        (
            Some("FixFromIncident"),
            "fix the cause an investigation found",
        ),
        (
            Some("FixLlmQuality"),
            "synthesize golden eval tests and fix an LLM quality, tool-loop, or cost regression",
        ),
        (Some("GitHubIssueFix"), "fix a GitHub issue"),
        (
            Some("GitHubPullRequestRevision"),
            "revise a GitHub pull request",
        ),
        (
            Some("GitHubPullRequestReview"),
            "review a GitHub pull request",
        ),
        (Some("CodeRequest"), "a request"),
        (Some("FixException"), "fix an exception"),
        (None, "fix an exception"),
    ] {
        assert_eq!(describe_recipe(task_type), expected);
    }

    // All insight_dashboard_path lanes.
    let pid = Uuid::nil();
    let iid = Uuid::nil();
    assert_eq!(
        insight_dashboard_path(pid, iid, Some("ProfileHotspot")),
        format!("/{pid}/profiles/ai/insights/{iid}")
    );
    assert_eq!(
        insight_dashboard_path(pid, iid, Some("TraceSlowOperation")),
        format!("/{pid}/traces/ai/insights/{iid}")
    );
    assert_eq!(
        insight_dashboard_path(pid, iid, Some("NewException")),
        format!("/{pid}/exceptions/ai/insights/{iid}")
    );
    assert_eq!(
        insight_dashboard_path(pid, iid, Some("LogNoisyPattern")),
        format!("/{pid}/logs/ai/insights/{iid}")
    );
    assert_eq!(
        insight_dashboard_path(pid, iid, Some("MetricHighCardinality")),
        format!("/{pid}/metrics/ai/insights/{iid}")
    );
    assert_eq!(
        insight_dashboard_path(pid, iid, Some("OtherKind")),
        format!("/{pid}/ai/insights/{iid}")
    );

    // working_pull_request ignores closed, empty branch, wrong repo.
    let repo_id = Uuid::new_v4();
    let prs = vec![
        TaskPullRequest {
            state: Some("merged".to_string()),
            head_ref_name: Some("b1".to_string()),
            code_repository_id: Some(repo_id),
            ..TaskPullRequest::default()
        },
        TaskPullRequest {
            state: Some(String::new()),
            head_ref_name: Some(String::new()),
            code_repository_id: Some(repo_id),
            ..TaskPullRequest::default()
        },
        TaskPullRequest {
            state: Some("open".to_string()),
            head_ref_name: Some("b2".to_string()),
            code_repository_id: Some(Uuid::new_v4()),
            ..TaskPullRequest::default()
        },
        TaskPullRequest {
            state: None,
            head_ref_name: Some("feat/open".to_string()),
            code_repository_id: Some(repo_id),
            number: Some(9),
            ..TaskPullRequest::default()
        },
    ];
    let w = working_pull_request(&prs, repo_id);
    assert_eq!(
        w.and_then(|p| p.head_ref_name.as_deref()),
        Some("feat/open")
    );

    // agent_context_item with/without content, Note vs snapshot.
    let note = json!({"type": "Note", "label": "My note", "path": "a.rs", "url": "https://x", "text": "body"});
    let with_c = agent_context_item(&note, true);
    assert_eq!(with_c["content"], json!("body"));
    assert_eq!(with_c["path"], json!("a.rs"));
    assert_eq!(with_c["url"], json!("https://x"));
    let without_c = agent_context_item(&note, false);
    assert!(without_c.get("content").is_none());
    let snap = json!({"type": "Incident", "label": "Inc", "snapshot": "snap-data"});
    assert_eq!(
        agent_context_item(&snap, true)["content"],
        json!("snap-data")
    );

    // describe_reply covering PR with description (no summary), filesChanged, Error/Stale/Cancelled/NoFixFound, empty fallback.
    let pr_no_num = TaskPullRequest {
        number: Some(0),
        title: Some("Fix bug".to_string()),
        description: Some("Detailed PR description".to_string()),
        ..TaskPullRequest::default()
    };
    let turn_err = Turn {
        status: Some("Error".to_string()),
        error_message: Some("compile failed".to_string()),
        task_outcome: Some(json!({ "filesChanged": [{"path": "src/x.rs"}] })),
        ..Turn::default()
    };
    let r1 = describe_reply(&turn_err, &[&pr_no_num]);
    assert!(r1.contains("Opened pull request #?: Fix bug"));
    assert!(r1.contains("Detailed PR description"));
    assert!(r1.contains("Changed: src/x.rs"));
    assert!(r1.contains("This turn failed: compile failed"));

    let turn_stale = Turn {
        status: Some("Stale".to_string()),
        ..Turn::default()
    };
    assert_eq!(describe_reply(&turn_stale, &[]), "This turn failed.");

    let turn_cancelled = Turn {
        status: Some("Cancelled".to_string()),
        ..Turn::default()
    };
    assert_eq!(
        describe_reply(&turn_cancelled, &[]),
        "This turn was stopped before it finished."
    );

    let turn_nofix_msg = Turn {
        status: Some("NoFixFound".to_string()),
        error_message: Some("already fixed".to_string()),
        ..Turn::default()
    };
    assert_eq!(
        describe_reply(&turn_nofix_msg, &[]),
        "No change was made: already fixed"
    );
    let turn_nofix_empty = Turn {
        status: Some("NoFixFound".to_string()),
        ..Turn::default()
    };
    assert_eq!(
        describe_reply(&turn_nofix_empty, &[]),
        "No change was made."
    );
    assert_eq!(
        describe_reply(&Turn::default(), &[]),
        "(No reply was recorded for this turn.)"
    );

    // task_title: explicit title vs origin label vs recipe fallback.
    let subjects = Subjects::default();
    let titled = Turn {
        title: Some("Custom Title".to_string()),
        ..Turn::default()
    };
    assert_eq!(task_title(&titled, &subjects), "Custom Title");
    let untitled = Turn {
        code_fix_task_type: Some("FixPerformance".to_string()),
        ..Turn::default()
    };
    assert_eq!(task_title(&untitled, &subjects), "fix a slow trace");
}

#[tokio::test]
async fn covers_origin_text_exception_turns_reachability_and_full_build_in_postgres() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "code-task-brief-test".to_string(),
            ..PgServiceConfig::default()
        },
    );
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'Acme', $2, 'inst-123')"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Ada Lovelace', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("ada-{user_id}@example.com"))
    .bind(format!("ada-{user_id}"))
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
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'billing', $3, 'GitHub', 'acme', 'billing', 'main', 'inst-123')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{repo_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceAINote" ("_id", "version", "projectId", "serviceId", "note")
           VALUES ($1, 1, $2, $3, 'Validate webhook signatures before parsing')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    // assert_repository_reachable: connected repo succeeds; missing/unconnected fails.
    assert_repository_reachable(&db, project_id, Uuid::new_v4(), repo_id).await?;
    let missing_repo = Uuid::new_v4();
    assert!(
        assert_repository_reachable(&db, project_id, Uuid::new_v4(), missing_repo)
            .await
            .is_err()
    );

    // Exception row for describe_exception + describe_origin_text.
    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "stackTrace", "fingerprint", "firstSeenInRelease", "lastSeenInRelease")
           VALUES ($1, 1, $2, $3, 'TypeError', 'Cannot read property id',
               $4, 'fp-1', 'v1.0.0', 'v1.1.0')"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(svc_id)
    .bind("TypeError: Cannot read property id\n    at pay (src/pay.ts:12:4)")
    .execute(&pool)
    .await?;
    let missing_exc = describe_exception(&pool, Uuid::new_v4()).await;
    assert!(missing_exc.is_empty());
    let exc_lines = describe_exception(&pool, exc_id).await;
    assert!(exc_lines[0].contains("TypeError: Cannot read property id"));
    assert!(exc_lines
        .iter()
        .any(|l| l.contains("at pay (src/pay.ts:12:4)")));

    // describe_origin_text variants: SecurityCase, Incident+analysis, Trace+findings, Service, GitHubIssue, GitHubPullRequest, llmQualityFix.
    let subjects = Subjects::default();
    let sec_turn = Turn {
        triggered_by_security_case_id: Some(Uuid::new_v4()),
        triggered_by_telemetry_exception_id: Some(exc_id),
        code_fix_task_type: Some("FixException".to_string()),
        ..Turn::default()
    };
    let sec_text = describe_origin_text(&pool, &sec_turn, &subjects).await;
    assert!(sec_text.contains("It came from security case"));
    assert!(sec_text.contains("TypeError"));

    let inc_turn = Turn {
        triggered_by_incident_id: Some(Uuid::new_v4()),
        code_fix_task_type: Some("FixFromIncident".to_string()),
        task_context: Some(json!({
            "sourceInvestigationRunId": "inv-1",
            "sourceInvestigationAnalysisMarkdown": "Root cause was pool leak."
        })),
        ..Turn::default()
    };
    let inc_text = describe_origin_text(&pool, &inc_turn, &subjects).await;
    assert!(inc_text.contains("It came from incident"));
    assert!(inc_text.contains("Root cause was pool leak."));

    let trace_turn = Turn {
        code_fix_task_type: Some("FixPerformance".to_string()),
        task_context: Some(json!({
            "traceId": "t-1",
            "serviceName": "billing",
            "performanceFindings": [{"headline": "N+1 query on invoices"}]
        })),
        ..Turn::default()
    };
    let trace_text = describe_origin_text(&pool, &trace_turn, &subjects).await;
    assert!(trace_text.contains("It came from a slow trace in billing."));
    assert!(trace_text.contains("- N+1 query on invoices"));

    let svc_turn = Turn {
        code_fix_task_type: Some("ImproveLogging".to_string()),
        task_context: Some(json!({
            "telemetryServiceId": svc_id.to_string(),
            "serviceName": "billing"
        })),
        ..Turn::default()
    };
    let svc_text = describe_origin_text(&pool, &svc_turn, &subjects).await;
    assert!(svc_text.contains("It is about the service billing."));

    let gh_issue_turn = Turn {
        code_fix_task_type: Some("GitHubIssueFix".to_string()),
        task_context: Some(json!({
            "github": {
                "codeRepositoryId": repo_id.to_string(),
                "installationId": "inst-123",
                "organizationName": "acme",
                "repositoryName": "billing",
                "commandType": "Fix",
                "issueNumber": 55,
                "instruction": "Please add retry backoff"
            }
        })),
        ..Turn::default()
    };
    let gh_issue_text = describe_origin_text(&pool, &gh_issue_turn, &subjects).await;
    assert!(gh_issue_text.contains("It came from GitHub issue #55."));
    assert!(gh_issue_text.contains("What was asked there: Please add retry backoff"));

    let gh_pr_turn = Turn {
        code_fix_task_type: Some("GitHubPullRequestRevision".to_string()),
        task_context: Some(json!({
            "github": {
                "codeRepositoryId": repo_id.to_string(),
                "installationId": "inst-123",
                "organizationName": "acme",
                "repositoryName": "billing",
                "commandType": "Revise",
                "pullRequestNumber": 77
            },
            "llmQualityFix": {
                "privacyRedacted": true,
                "primaryFailureMode": "ToolLoop",
                "request": "Stop calling search_logs endlessly",
                "clusters": [{}]
            }
        })),
        ..Turn::default()
    };
    let gh_pr_text = describe_origin_text(&pool, &gh_pr_turn, &subjects).await;
    assert!(gh_pr_text.contains("It came from GitHub pull request #77."));
    assert!(gh_pr_text.contains("Privacy-redacted LLM failure summary (ToolLoop):"));
    assert!(gh_pr_text.contains("Stop calling search_logs endlessly"));

    // describe_turn: CodeRequest by OneUptime + non-first asked-again with author.
    let mut people = HashMap::new();
    people.insert(user_id, "Ada Lovelace".to_string());
    let ou_turn = Turn {
        id: Uuid::new_v4(),
        code_fix_task_type: Some("CodeRequest".to_string()),
        triggered_by_ai_insight_id: Some(Uuid::new_v4()),
        task_context: Some(json!({"request": {"message": "Auto fix", "context": []}})),
        ..Turn::default()
    };
    let [person_ou, _] = describe_turn(&pool, &ou_turn, true, &people, &subjects, &[]).await;
    assert_eq!(person_ou["author"], json!("OneUptime"));

    let retry_turn = Turn {
        id: Uuid::new_v4(),
        user_id: Some(user_id),
        code_fix_task_type: Some("FixException".to_string()),
        ..Turn::default()
    };
    let [person_retry, _] = describe_turn(&pool, &retry_turn, false, &people, &subjects, &[]).await;
    assert_eq!(person_retry["author"], json!("Ada Lovelace"));
    assert_eq!(person_retry["text"], json!(CODE_TASK_BRIEF_ASKED_AGAIN));

    // Full build() end-to-end: insight-triggered first turn + working PR + reply CodeRequest turn + LessonStore.
    let insight_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "title", "detailMarkdown", "insightType",
               "severity", "status", "fingerprint", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'Slow billing query', 'Detail markdown', 'TraceSlowOperation', 'High', 'Open', 'fp-i1', NOW(), NOW())"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let task_id = Uuid::new_v4();
    let reply_id = Uuid::new_v4();
    let t1 = Utc::now() - Duration::minutes(10);
    let t2 = Utc::now() - Duration::minutes(5);
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeRepositoryId", "codeFixTaskType", "taskNumber", "title",
               "triggeredByAiInsightId", "taskContext", "taskOutcome", "createdAt")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, 'CodeRequest', 42, 'Fix slow billing',
               $4, $5, $6, $7)"#,
    )
    .bind(task_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(insight_id)
    .bind(json!({
        "serviceName": "billing",
        "telemetryServiceId": svc_id.to_string(),
        "request": {
            "message": "Speed up invoice listing",
            "baseBranch": "release/2.0",
            "context": [{"type": "Note", "label": "Context", "text": "Use composite index"}]
        }
    }))
    .bind(json!({
        "summary": "Added composite index",
        "filesChanged": [{"path": "src/invoices.sql"}]
    }))
    .bind(t1)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "aiRunId", "title", "description", "pullRequestUrl", "pullRequestNumber",
               "pullRequestState", "headRefName", "baseRefName")
           VALUES ($1, 1, $2, $3, $4, 'Speed up invoices', 'Adds index',
               'https://github.com/acme/billing/pull/101', 101, 'open', 'fix/invoices', 'release/2.0')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(repo_id)
    .bind(task_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeRepositoryId", "codeTaskId", "codeFixTaskType", "userId", "taskContext", "createdAt")
           VALUES ($1, 1, $2, 'CodeFix', 'Running', $3, $4, 'CodeRequest', $5, $6, $7)"#,
    )
    .bind(reply_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(task_id)
    .bind(user_id)
    .bind(json!({
        "request": {
            "message": "Also cover pagination",
            "context": [{"type": "Note", "label": "Follow-up", "text": "Keep cursor stable"}]
        }
    }))
    .bind(t2)
    .execute(&pool)
    .await?;

    let lesson_store = LessonStore::new(Arc::new(LocalCacheBackend::new(1_000)));
    let mut repo_map = Map::new();
    repo_map.insert("repositoryName".to_string(), json!("billing"));
    repo_map.insert("mainBranchName".to_string(), json!("main"));

    let built = build(BriefInput {
        pool: &pool,
        db: &db,
        dashboard_url: "https://dash.example.com/",
        project_id,
        run_id: reply_id,
        repository: repo_map.clone(),
        repository_id: repo_id,
        lessons: Some(&lesson_store),
    })
    .await?;
    assert_eq!(built["taskNumber"], json!(42));
    assert_eq!(built["taskTitle"], json!("Fix slow billing"));
    assert_eq!(built["requestedBy"], json!("Ada Lovelace"));
    assert_eq!(built["workingBranch"], json!("fix/invoices"));
    assert_eq!(built["baseBranch"], json!("release/2.0"));
    assert_eq!(built["repository"]["mainBranchName"], json!("release/2.0"));
    assert_eq!(built["pullRequest"]["number"], json!(101));
    assert_eq!(built["startedBy"]["finding"], json!("Slow billing query"));
    assert_eq!(
        built["startedBy"]["findingUrl"],
        json!(format!(
            "https://dash.example.com/{project_id}/traces/ai/insights/{insight_id}"
        ))
    );
    assert!(built["memoryBrief"]
        .as_str()
        .is_some_and(|s| s.contains("Validate webhook signatures")));
    assert_eq!(built["conversation"].as_array().map(Vec::len), Some(2));
    assert_eq!(built["omittedTurns"], json!(0));

    // Error paths: missing run and non-CodeRequest run.
    let err_missing = build(BriefInput {
        pool: &pool,
        db: &db,
        dashboard_url: "https://dash.example.com",
        project_id,
        run_id: Uuid::new_v4(),
        repository: repo_map.clone(),
        repository_id: repo_id,
        lessons: None,
    })
    .await;
    assert!(err_missing.is_err());

    let non_req_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType")
           VALUES ($1, 1, $2, 'CodeFix', 'Queued', 'FixException')"#,
    )
    .bind(non_req_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let err_not_req = build(BriefInput {
        pool: &pool,
        db: &db,
        dashboard_url: "https://dash.example.com",
        project_id,
        run_id: non_req_id,
        repository: repo_map,
        repository_id: repo_id,
        lessons: None,
    })
    .await;
    assert!(err_not_req.is_err());

    Ok(())
}
