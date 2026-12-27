//! Unit and live PostgreSQL tests covering `production_review/runner.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheError, LocalCacheBackend};
use ou_code_host::github::app::check_runs::{CheckRunContent, CheckRunWritten};
use ou_code_host::hosts::types::{
    CodeHostChangedFile, CodeHostChangedFiles, CodeHostComment, CodeHostPullRequestDetails,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Value};
use uuid::Uuid;

use super::super::host::{
    LineSuggestion, LineSuggestionFormat, ProductionReviewHost, ReviewHostError,
    ReviewHostErrorKind,
};
use super::super::queue::{
    ProductionReviewQueue, ProductionReviewRequest, ReviewRun, ReviewedHost,
};
use super::super::report::{
    ProductionReviewAiNoteCode, ProductionReviewDataImpactJson, ProductionReviewExceptionJson,
    ProductionReviewIncidentsJson, ProductionReviewPointJson, ProductionReviewPosting,
    ProductionReviewPullRequestContent, ProductionReviewPullRequestJson, ProductionReviewReport,
    ProductionReviewSection, ProductionReviewTrigger, ProductionReviewWhere,
};
use super::super::repository_profile::{
    CodeLocation, ProfiledFunction, RepositoryReads, ServiceOperation, ServiceTraffic,
};
use super::super::scope::{RumApplicationFacts, ScopeReads};
use super::super::sensitive_report::{
    ProductionReviewLeakJson, ProductionReviewLeakSuggestionJson,
    ProductionReviewSensitiveDataJson, SensitiveDataAiNoteCode,
};
use super::*;
use crate::change_impact::{ChangeWindowStats, NewExceptionType};
use crate::code_fix::telemetry_scope::{RepositoryServices, RepositoryServicesGap};
use crate::code_task::ResolvableRepository;
use crate::recent_changes::{ChangeTelemetry, RecordedChange};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{LlmLogRecord, LlmLogStatus};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct NoServices;

#[async_trait]
impl ScopeReads for NoServices {
    async fn repository_services(
        &self,
        _project_id: Uuid,
        _code_repository_id: Uuid,
    ) -> Result<RepositoryServices, DbError> {
        Ok(RepositoryServices {
            repository: None,
            services: Vec::new(),
            gap: Some(RepositoryServicesGap::NoServiceMapped),
        })
    }

    async fn resolvable_repositories(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        Ok(Vec::new())
    }

    async fn rum_applications(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<RumApplicationFacts>, DbError> {
        Ok(Vec::new())
    }
}

struct NoTelemetry;

#[async_trait]
impl ChangeTelemetry for NoTelemetry {
    async fn window_stats(
        &self,
        _project_id: Uuid,
        _service_id: Uuid,
        _from: DateTime<Utc>,
        _to: DateTime<Utc>,
    ) -> Result<ChangeWindowStats, String> {
        Err("not read".to_string())
    }

    async fn new_exception_types(
        &self,
        _project_id: Uuid,
        _service_id: Uuid,
        _version: &str,
        _from: DateTime<Utc>,
        _to: DateTime<Utc>,
    ) -> Result<Vec<NewExceptionType>, String> {
        Err("not read".to_string())
    }
}

#[async_trait]
impl RepositoryReads for NoTelemetry {
    async fn traffic(
        &self,
        _: Uuid,
        _: &[Uuid],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<ServiceTraffic>, String> {
        Err("not read".to_string())
    }

    async fn operations(
        &self,
        _: Uuid,
        _: &[Uuid],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<ServiceOperation>, String> {
        Err("not read".to_string())
    }

    async fn code_locations(
        &self,
        _: Uuid,
        _: &[Uuid],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<CodeLocation>, String> {
        Err("not read".to_string())
    }

    async fn functions(
        &self,
        _: Uuid,
        _: Uuid,
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<ProfiledFunction>, String> {
        Err("not read".to_string())
    }

    async fn changes(
        &self,
        _: Uuid,
        _: &[Uuid],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<RecordedChange>, String> {
        Err("not read".to_string())
    }
}

#[derive(Debug)]
struct StubLlm {
    enabled: bool,
    response_text: String,
    calls: AtomicUsize,
}

#[async_trait]
impl ProjectLlm for StubLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.enabled {
            Ok(())
        } else {
            Err(DbError::BadData("AI disabled".to_string()))
        }
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(AiLogResponse {
            content: self.response_text.clone(),
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(request.project_id, LlmLogStatus::Success),
        })
    }
}

struct StubDataReads {
    fail: bool,
    impact: Vec<ProductionReviewDataImpactJson>,
    sensitive: ProductionReviewSensitiveDataJson,
    leak_note: Option<SensitiveDataAiNoteCode>,
    leak_calls: AtomicUsize,
}

#[async_trait]
impl DataReads for StubDataReads {
    async fn data_impact(
        &self,
        _project_id: Uuid,
        _files: &[CodeHostChangedFile],
        _service_ids: &[Uuid],
        _now: DateTime<Utc>,
    ) -> Result<Vec<ProductionReviewDataImpactJson>, String> {
        if self.fail {
            Err("data impact unavailable".to_string())
        } else {
            Ok(self.impact.clone())
        }
    }

    async fn sensitive_data(
        &self,
        input: SensitiveDataInput<'_>,
    ) -> Result<ProductionReviewSensitiveDataJson, String> {
        let _ = format!("{input:?}");
        let _ = input.privacy.is_private().await;
        if self.fail {
            Err("sensitive data unavailable".to_string())
        } else {
            Ok(self.sensitive.clone())
        }
    }

    fn leak_input_hash(
        &self,
        pull_request_title: &str,
        points: &[ProductionReviewLeakJson],
        _files: &[LeakFile],
    ) -> String {
        format!("hash:{pull_request_title}:{}", points.len())
    }

    async fn leak_review(&self, input: LeakReviewInput<'_>) -> LeakReviewResult {
        self.leak_calls.fetch_add(1, Ordering::SeqCst);
        let mut section = input.section.clone();
        section.is_ai_read = true;
        LeakReviewResult {
            section,
            note: self.leak_note,
        }
    }
}

#[derive(Default)]
struct StubHost {
    provider: Option<CodeRepositoryType>,
    is_public: Option<bool>,
    writes_checks: bool,
    writes_statuses: bool,
    writes_sugs: bool,
    refuse_comment_kind: Option<ReviewHostErrorKind>,
    fail_check: bool,
    fail_status: bool,
    fail_suggestions: bool,
    comment_calls: AtomicUsize,
    check_calls: AtomicUsize,
    status_calls: AtomicUsize,
    suggestion_calls: AtomicUsize,
}

#[async_trait]
impl ProductionReviewHost for StubHost {
    fn provider(&self) -> CodeRepositoryType {
        self.provider.unwrap_or(CodeRepositoryType::GitHub)
    }

    async fn get_pull_request(
        &self,
        number: u64,
    ) -> Result<CodeHostPullRequestDetails, ReviewHostError> {
        Ok(CodeHostPullRequestDetails {
            number: i64::try_from(number).unwrap_or(1),
            title: "Fix charge".to_string(),
            html_url: format!("https://github.com/acme/api/pull/{number}"),
            author_login: "alice".to_string(),
            author_id: String::new(),
            head_sha: "abcdef1234567890".to_string(),
            base_ref_name: "main".to_string(),
            head_ref_name: "fix/charge".to_string(),
            is_open: true,
            is_merged: false,
            is_draft: false,
            is_from_fork: false,
            changed_files_count: 1,
            changed_line_count: 5,
            labels: Vec::new(),
            body: None,
            diff_refs: None,
            updated_at: "2026-10-22T00:00:00Z".to_string(),
        })
    }

    async fn list_files(
        &self,
        _pull_request: &CodeHostPullRequestDetails,
        _max_files: usize,
    ) -> Result<CodeHostChangedFiles, ReviewHostError> {
        Ok(CodeHostChangedFiles {
            files: Vec::new(),
            has_more: false,
        })
    }

    async fn is_repository_public(&self) -> Option<bool> {
        self.is_public
    }

    async fn write_comment(
        &self,
        _pull_request_number: u64,
        _pull_request_url: &str,
        _comment_id: Option<i64>,
        _body: &str,
    ) -> Result<CodeHostComment, ReviewHostError> {
        self.comment_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(kind) = self.refuse_comment_kind {
            return Err(ReviewHostError {
                kind,
                message: "comment refused".to_string(),
            });
        }
        Ok(CodeHostComment {
            comment_id: 999,
            html_url: "https://github.com/acme/api/pull/1#issuecomment-999".to_string(),
        })
    }

    fn writes_check_runs(&self) -> bool {
        self.writes_checks
    }

    async fn write_check_run(
        &self,
        _check_run_id: Option<i64>,
        _check_run_head_sha: Option<&str>,
        _content: &CheckRunContent,
    ) -> Result<Option<CheckRunWritten>, ReviewHostError> {
        self.check_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_check {
            return Err(ReviewHostError {
                kind: ReviewHostErrorKind::Other,
                message: "check failed".to_string(),
            });
        }
        Ok(Some(CheckRunWritten {
            check_run_id: 777,
            html_url: "https://github.com/acme/api/runs/777".to_string(),
        }))
    }

    fn writes_commit_statuses(&self) -> bool {
        self.writes_statuses
    }

    async fn write_commit_status(
        &self,
        _head_sha: &str,
        _is_failure: bool,
        _name: &str,
        _description: &str,
        _target_url: &str,
    ) -> Result<(), ReviewHostError> {
        self.status_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_status {
            return Err(ReviewHostError {
                kind: ReviewHostErrorKind::Other,
                message: "status failed".to_string(),
            });
        }
        Ok(())
    }

    fn writes_suggestions(&self) -> bool {
        self.writes_sugs
    }

    async fn write_suggestions(
        &self,
        _pull_request: &CodeHostPullRequestDetails,
        _body: &str,
        suggestions: &[LineSuggestion],
    ) -> Result<Vec<String>, ReviewHostError> {
        self.suggestion_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_suggestions {
            return Err(ReviewHostError {
                kind: ReviewHostErrorKind::Other,
                message: "suggestions failed".to_string(),
            });
        }
        Ok(suggestions.iter().map(|s| s.key.clone()).collect())
    }

    async fn line_suggestion_format(&self) -> LineSuggestionFormat {
        LineSuggestionFormat::Suggestion
    }
}

struct FailingCounters;

#[async_trait]
impl AtomicCacheBackend for FailingCounters {
    async fn increment_if_below(
        &self,
        _key: &str,
        _by: u64,
        _limit: u64,
        _ttl: Duration,
    ) -> Result<Option<u64>, CacheError> {
        Err(CacheError::Backend("cache offline".to_string()))
    }

    async fn increment_with_expiry(&self, _key: &str, _ttl: Duration) -> Result<u64, CacheError> {
        Err(CacheError::Backend("cache offline".to_string()))
    }

    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: Duration,
    ) -> Result<bool, CacheError> {
        Err(CacheError::Backend("cache offline".to_string()))
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Err(CacheError::Backend("cache offline".to_string()))
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("cache offline".to_string()))
    }
}

fn make_runner(
    pool: sqlx::PgPool,
    db: Arc<PgService>,
    llm: Arc<dyn ProjectLlm>,
) -> ProductionReviewRunner {
    let queue = ProductionReviewQueue::new(pool.clone(), Semaphore::in_process());
    let hosts = ProductionReviewHosts::new(Arc::clone(&db));
    let scope = Arc::new(ProductionReviewScope::new(Arc::new(NoServices)));
    let profile = Arc::new(RepositoryProfile::new(Arc::new(NoTelemetry), None));
    let findings = Arc::new(FindingsReads::new(pool.clone(), None));
    ProductionReviewRunner::new(
        pool,
        queue,
        hosts,
        scope,
        profile,
        findings,
        llm,
        "https://dash.example.com",
        "OneUptime",
    )
}

fn sample_run(project_id: Uuid, repo_id: Option<Uuid>, context: Option<Value>) -> ReviewRun {
    ReviewRun {
        id: Uuid::new_v4(),
        project_id,
        status: Some("Running".to_string()),
        attempt_count: 0,
        code_repository_id: repo_id,
        task_context: context,
        task_outcome: None,
        created_at: Some(Utc::now()),
    }
}

fn empty_report() -> ProductionReviewReport {
    ProductionReviewReport {
        pull_request: ProductionReviewPullRequestJson::default(),
        reviewed_at: "2026-10-22T00:00:00.000Z".to_string(),
        trigger: ProductionReviewTrigger::OneUptime,
        changed_file_count: 1,
        code_file_count: 1,
        services: Vec::new(),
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
        posting: ProductionReviewPosting::None,
        is_public_repository: None,
        comment_url: None,
        is_comment_refused: None,
    }
}

fn review_ctx_from(value: Value) -> ProductionReviewTaskContext {
    ProductionReviewTaskContext::from_map(value.as_object().cloned().unwrap_or_default())
}

fn sample_repo(id: Uuid, fail_on_leak: bool) -> RepositoryUnderReview {
    RepositoryUnderReview {
        id,
        provider: CodeRepositoryType::GitHub,
        github_app_installation_id: Some("inst-1".to_string()),
        is_production_review_enabled: true,
        pull_request_content: ProductionReviewPullRequestContent::Review,
        llm_provider_id: None,
        is_fail_on_leak_enabled: fail_on_leak,
        label_names: Vec::new(),
    }
}

#[tokio::test]
async fn covers_runner_data_ai_read_posting_limits_and_postgres_skips() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "pr-runner-test".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Production', 'production', '#ff0000')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "isProductionReviewEnabled", "isProductionReviewFailOnLeakEnabled")
           VALUES ($1, 1, $2, 'api', $3, 'GitHub', 'acme', 'api', 'main', TRUE, TRUE)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("api-{repo_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(repo_id)
    .bind(label_id)
    .execute(&pool)
    .await?;

    let llm_ok = Arc::new(StubLlm {
        enabled: true,
        response_text: r#"{"points":["Watch card.id null checks"]}"#.to_string(),
        calls: AtomicUsize::new(0),
    });
    let runner_base = make_runner(pool.clone(), Arc::clone(&db), llm_ok.clone());
    assert!(format!("{runner_base:?}").contains("reads_data: false"));
    assert_eq!(ReviewFailed("boom".to_string()).to_string(), "boom");

    // 1. repository() loads labels and settings; unknown repo returns None.
    let loaded = runner_base
        .repository(project_id, repo_id)
        .await?
        .ok_or("repo missing")?;
    assert!(loaded.is_production_review_enabled);
    assert!(loaded.is_fail_on_leak_enabled);
    assert!(loaded.label_names.contains(&"Production".to_string()));
    assert!(runner_base
        .repository(project_id, Uuid::new_v4())
        .await?
        .is_none());

    // 2. begin_due_reviews skips when Code product is switched off, and returns 0 when queue empty.
    let products_off = ServerProducts::new(Arc::clone(&db), "code", false);
    let runner_with_products = runner_base.clone().with_server_products(products_off);
    assert_eq!(runner_with_products.begin_due_reviews().await?, 0);
    assert_eq!(runner_base.begin_due_reviews().await?, 0);

    // 3. review() skip paths on real AIRun rows: missing context & unconnected repository.
    let run_no_ctx_id = Uuid::new_v4();
    let run_unconn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType", "codeRepositoryId", "taskContext")
           VALUES ($1, 1, $3, 'CodeFix', 'Running', 'GitHubPullRequestProductionReview', $4, NULL),
                  ($2, 1, $3, 'CodeFix', 'Running', 'GitHubPullRequestProductionReview', $4, $5)"#,
    )
    .bind(run_no_ctx_id)
    .bind(run_unconn_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(json!({
        "productionReview": { "requestNumber": 1, "requestedAt": "2026-10-22T10:00:00Z", "headSha": "abc1234", "trigger": "PullRequestChanged" },
        "github": {
            "kind": "PullRequest",
            "codeRepositoryId": repo_id.to_string(),
            "commandType": "ProductionReview",
            "pullRequestNumber": 7,
            "organizationName": "acme",
            "repositoryName": "api",
            "installationId": "inst-1"
        }
    }))
    .execute(&pool)
    .await?;

    let r1 = runner_base
        .review(
            &ReviewRun {
                id: run_no_ctx_id,
                project_id,
                status: Some("Running".to_string()),
                attempt_count: 0,
                code_repository_id: Some(repo_id),
                task_context: None,
                task_outcome: None,
                created_at: Some(Utc::now()),
            },
            &AtomicBool::new(false),
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(r1.report.is_none());

    let r2 = runner_base
        .review(&ReviewRun {
            id: run_unconn_id,
            project_id,
            status: Some("Running".to_string()),
            attempt_count: 0,
            code_repository_id: Some(repo_id),
            task_context: Some(json!({
                "productionReview": { "requestNumber": 1, "requestedAt": "2026-10-22T10:00:00Z", "headSha": "abc1234", "trigger": "PullRequestChanged" },
                "github": {
                    "kind": "PullRequest",
                    "codeRepositoryId": repo_id.to_string(),
                    "commandType": "ProductionReview",
                    "pullRequestNumber": 7,
                    "organizationName": "acme",
                    "repositoryName": "api",
                    "installationId": "inst-1"
                }
            })),
            task_outcome: None,
            created_at: Some(Utc::now()),
        }, &AtomicBool::new(false))
        .await
        .map_err(|e| e.to_string())?;
    assert!(r2.skipped_because.is_some());

    // 4. read_data_and_sensitive_sections: None, Err, and Ok.
    let host_private = StubHost {
        is_public: Some(false),
        ..StubHost::default()
    };
    let asked = AskedOnce {
        host: &host_private,
        answer: tokio::sync::OnceCell::new(),
    };
    let mut unread = Vec::new();
    let (di_none, sd_none) = runner_base
        .read_data_and_sensitive_sections(
            project_id,
            &loaded,
            &[],
            &[],
            Utc::now(),
            &asked,
            &mut unread,
        )
        .await;
    assert!(di_none.is_empty() && sd_none.is_none());
    assert_eq!(
        unread,
        vec![
            ProductionReviewSection::Data,
            ProductionReviewSection::SensitiveData
        ]
    );

    let data_err = Arc::new(StubDataReads {
        fail: true,
        impact: Vec::new(),
        sensitive: ProductionReviewSensitiveDataJson::default(),
        leak_note: None,
        leak_calls: AtomicUsize::new(0),
    });
    let runner_data_err = runner_base.clone().with_data_reads(data_err);
    let mut unread_err = Vec::new();
    let _ = runner_data_err
        .read_data_and_sensitive_sections(
            project_id,
            &loaded,
            &[],
            &[],
            Utc::now(),
            &asked,
            &mut unread_err,
        )
        .await;
    assert_eq!(unread_err.len(), 2);

    let leak_point = ProductionReviewLeakJson {
        key: "leak-1".to_string(),
        path: "src/pay.ts".to_string(),
        fails_check: true,
        text: "Logs raw card PAN".to_string(),
        fix: "Mask PAN".to_string(),
        suggestion: Some(ProductionReviewLeakSuggestionJson {
            start_line: 10,
            end_line: 10,
            replacement: vec!["log(mask(card));".to_string()],
            original: vec!["log(card);".to_string()],
            is_by_ai: false,
        }),
        ..ProductionReviewLeakJson::default()
    };
    let data_ok = Arc::new(StubDataReads {
        fail: false,
        impact: Vec::new(),
        sensitive: ProductionReviewSensitiveDataJson {
            points: vec![leak_point.clone()],
            ..ProductionReviewSensitiveDataJson::default()
        },
        leak_note: None,
        leak_calls: AtomicUsize::new(0),
    });
    let runner_data_ok = runner_base
        .clone()
        .with_data_reads(data_ok.clone())
        .with_counters(Arc::new(LocalCacheBackend::new(100)));
    let mut unread_ok = Vec::new();
    let (_di_ok, sd_ok) = runner_data_ok
        .read_data_and_sensitive_sections(
            project_id,
            &loaded,
            &[],
            &[],
            Utc::now(),
            &asked,
            &mut unread_ok,
        )
        .await;
    assert!(unread_ok.is_empty());
    assert_eq!(sd_ok.as_ref().map(|s| s.points.len()), Some(1));

    // 5. add_ai_read: AI off, daily limit reached, fresh LLM + leak review, cached hashes reuse, failing counters fail-open.
    let files = vec![CodeHostChangedFile {
        filename: "src/pay.ts".to_string(),
        previous_filename: None,
        status: "modified".to_string(),
        additions: 2,
        deletions: 1,
        patch: Some("@@ -10,1 +10,2 @@\n+log(card);".to_string()),
    }];
    let changed = read_changed_code(
        &[PullRequestFileInput {
            filename: "src/pay.ts".to_string(),
            previous_filename: None,
            status: "modified".to_string(),
            patch: Some("@@ -10,1 +10,2 @@\n+log(card);".to_string()),
        }],
        false,
    );
    let make_signal_report = || {
        let mut r = empty_report();
        r.pull_request.title = "Fix pay".to_string();
        r.pull_request.head_sha = "abcdef1234567890".to_string();
        r.pull_request.url = "https://github.com/acme/api/pull/7".to_string();
        r.exceptions = vec![ProductionReviewExceptionJson {
            exception_id: "00000000-0000-0000-0000-000000000001".to_string(),
            exception_type: "TypeError".to_string(),
            service_id: "00000000-0000-0000-0000-000000000002".to_string(),
            service_name: "billing".to_string(),
            path: "src/pay.ts".to_string(),
            line: Some(10),
            function_name: None,
            where_: ProductionReviewWhere::ChangedLine,
            occurrences: 5,
            is_window_count: true,
            first_seen_at: None,
            last_seen_at: None,
            is_unhandled: true,
            is_new: true,
            suspect_commit: None,
        }];
        r.sensitive_data = Some(ProductionReviewSensitiveDataJson {
            points: vec![leak_point.clone()],
            ..ProductionReviewSensitiveDataJson::default()
        });
        r
    };

    // 5a. AI disabled.
    let llm_off = Arc::new(StubLlm {
        enabled: false,
        response_text: String::new(),
        calls: AtomicUsize::new(0),
    });
    let runner_off =
        make_runner(pool.clone(), Arc::clone(&db), llm_off).with_data_reads(data_ok.clone());
    let run_obj = sample_run(project_id, Some(repo_id), None);
    let review_ctx = review_ctx_from(json!({}));
    let mut rep_off = make_signal_report();
    let mut upd_off = ProductionReviewContextUpdate::default();
    runner_off
        .add_ai_read(
            &run_obj,
            &review_ctx,
            &mut rep_off,
            &files,
            &changed,
            &loaded,
            Utc::now(),
            &mut upd_off,
        )
        .await;
    assert_eq!(
        rep_off.ai_note.as_ref().map(|n| n.code),
        Some(ProductionReviewAiNoteCode::AiOff)
    );
    assert_eq!(
        rep_off.sensitive_data.as_ref().and_then(|s| s.ai_note),
        Some(SensitiveDataAiNoteCode::AiOff)
    );

    // 5b. Daily limit reached on PR.
    let now = Utc::now();
    let day = utc_day(now);
    let ctx_at_limit = review_ctx_from(json!({
        "aiReadDay": day,
        "aiReadsToday": 99
    }));
    let mut rep_lim = make_signal_report();
    let mut upd_lim = ProductionReviewContextUpdate::default();
    runner_data_ok
        .add_ai_read(
            &run_obj,
            &ctx_at_limit,
            &mut rep_lim,
            &files,
            &changed,
            &loaded,
            now,
            &mut upd_lim,
        )
        .await;
    assert_eq!(
        rep_lim.ai_note.as_ref().map(|n| n.code),
        Some(ProductionReviewAiNoteCode::DailyLimit)
    );

    // 5c. Fresh read with failing counters (fails open) -> invokes LLM + leak review and records hashes.
    let runner_fail_counters = runner_data_ok
        .clone()
        .with_counters(Arc::new(FailingCounters));
    let mut rep_fresh = make_signal_report();
    let mut upd_fresh = ProductionReviewContextUpdate::default();
    runner_fail_counters
        .add_ai_read(
            &run_obj,
            &review_ctx,
            &mut rep_fresh,
            &files,
            &changed,
            &loaded,
            now,
            &mut upd_fresh,
        )
        .await;
    assert!(upd_fresh.ai_input_hash.is_some());
    assert!(upd_fresh.sensitive_data_ai_input_hash.is_some());
    assert_eq!(upd_fresh.ai_reads_today, Some(1));

    // 5d. Cached input hashes reuse previous points and leak read without new LLM call!
    let cached_ctx = review_ctx_from(json!({
        "aiInputHash": upd_fresh.ai_input_hash,
        "sensitiveDataAiInputHash": upd_fresh.sensitive_data_ai_input_hash
    }));
    let mut cached_run = sample_run(project_id, Some(repo_id), None);
    rep_fresh.points = vec![ProductionReviewPointJson {
        text: "Cached point".to_string(),
        incident_ids: None,
    }];
    cached_run.task_outcome = Some(json!({ "productionReview": rep_fresh }));
    let calls_before = llm_ok.calls.load(Ordering::SeqCst);
    let mut rep_cached = make_signal_report();
    let mut upd_cached = ProductionReviewContextUpdate::default();
    runner_data_ok
        .add_ai_read(
            &cached_run,
            &cached_ctx,
            &mut rep_cached,
            &files,
            &changed,
            &loaded,
            now,
            &mut upd_cached,
        )
        .await;
    assert_eq!(llm_ok.calls.load(Ordering::SeqCst), calls_before);
    assert_eq!(
        rep_cached.points.first().map(|p| p.text.as_str()),
        Some("Cached point")
    );

    // 6. post(): quiet mode (no check runs vs check runs), normal full post (comment + check + status + suggestions), GitLab comment refusal, GitHub comment error, failing check/status/suggestions.
    let pr_details = host_private.get_pull_request(7).await?;
    let quiet_ctx = review_ctx_from(json!({
        "trigger": "PullRequestChanged"
    }));

    // 6a. Quiet mode without check runs (GitLab) -> writes commit status only.
    let gl_host = StubHost {
        provider: Some(CodeRepositoryType::GitLab),
        is_public: Some(false),
        writes_checks: false,
        writes_statuses: true,
        ..StubHost::default()
    };
    let asked_gl = AskedOnce {
        host: &gl_host,
        answer: tokio::sync::OnceCell::new(),
    };
    let mut quiet_rep = empty_report();
    quiet_rep.pull_request.head_sha = "abc1234".to_string();
    quiet_rep.sensitive_data = Some(ProductionReviewSensitiveDataJson::default());
    let mut upd_q = ProductionReviewContextUpdate::default();
    runner_data_ok
        .post(
            &run_obj,
            &quiet_ctx,
            &gl_host,
            &pr_details,
            &files,
            &loaded,
            &mut quiet_rep,
            &mut upd_q,
            &asked_gl,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(gl_host.comment_calls.load(Ordering::SeqCst), 0);
    assert_eq!(gl_host.status_calls.load(Ordering::SeqCst), 1);

    // 6b. Quiet mode with check runs (GitHub) -> writes check run, skips comment & suggestions.
    let gh_quiet = StubHost {
        provider: Some(CodeRepositoryType::GitHub),
        is_public: Some(false),
        writes_checks: true,
        writes_sugs: true,
        ..StubHost::default()
    };
    let asked_ghq = AskedOnce {
        host: &gh_quiet,
        answer: tokio::sync::OnceCell::new(),
    };
    runner_data_ok
        .post(
            &run_obj,
            &quiet_ctx,
            &gh_quiet,
            &pr_details,
            &files,
            &loaded,
            &mut quiet_rep,
            &mut upd_q,
            &asked_ghq,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(gh_quiet.comment_calls.load(Ordering::SeqCst), 0);
    assert_eq!(gh_quiet.check_calls.load(Ordering::SeqCst), 1);
    assert_eq!(gh_quiet.suggestion_calls.load(Ordering::SeqCst), 0);

    // 6c. Full non-quiet post: comment + check + status + suggestions!
    let full_host = StubHost {
        provider: Some(CodeRepositoryType::GitHub),
        is_public: Some(false),
        writes_checks: true,
        writes_statuses: true,
        writes_sugs: true,
        ..StubHost::default()
    };
    let asked_full = AskedOnce {
        host: &full_host,
        answer: tokio::sync::OnceCell::new(),
    };
    let mut rep_post = make_signal_report();
    let mut upd_post = ProductionReviewContextUpdate::default();
    runner_data_ok
        .post(
            &run_obj,
            &review_ctx,
            &full_host,
            &pr_details,
            &files,
            &loaded,
            &mut rep_post,
            &mut upd_post,
            &asked_full,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(upd_post.comment_id, Some(999));
    assert_eq!(upd_post.check_run_id, Some(777));
    assert_eq!(
        upd_post.suggested_leak_keys,
        Some(vec!["leak-1".to_string()])
    );
    assert_eq!(full_host.status_calls.load(Ordering::SeqCst), 1);

    // 6d. GitLab 403 comment refusal keeps review locally without failing; failing check/status/suggestions are non-fatal!
    let gl_refuse = StubHost {
        provider: Some(CodeRepositoryType::GitLab),
        is_public: Some(false),
        writes_checks: true,
        writes_statuses: true,
        writes_sugs: true,
        refuse_comment_kind: Some(ReviewHostErrorKind::Forbidden),
        fail_check: true,
        fail_status: true,
        fail_suggestions: true,
        ..StubHost::default()
    };
    let asked_glr = AskedOnce {
        host: &gl_refuse,
        answer: tokio::sync::OnceCell::new(),
    };
    let mut rep_ref = make_signal_report();
    let mut upd_ref = ProductionReviewContextUpdate::default();
    runner_data_ok
        .post(
            &run_obj,
            &review_ctx,
            &gl_refuse,
            &pr_details,
            &files,
            &loaded,
            &mut rep_ref,
            &mut upd_ref,
            &asked_glr,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(rep_ref.is_comment_refused, Some(true));
    assert_eq!(rep_ref.posting, ProductionReviewPosting::None);

    // 6e. GitHub comment refusal returns Err(ReviewFailed).
    let gh_refuse = StubHost {
        provider: Some(CodeRepositoryType::GitHub),
        is_public: Some(false),
        refuse_comment_kind: Some(ReviewHostErrorKind::Forbidden),
        ..StubHost::default()
    };
    let asked_ghr = AskedOnce {
        host: &gh_refuse,
        answer: tokio::sync::OnceCell::new(),
    };
    let mut rep_gh_err = make_signal_report();
    let err = runner_data_ok
        .post(
            &run_obj,
            &review_ctx,
            &gh_refuse,
            &pr_details,
            &files,
            &loaded,
            &mut rep_gh_err,
            &mut upd_ref,
            &asked_ghr,
        )
        .await;
    assert!(err.is_err());

    // 7. build_production_review_report sets no_services_reason when scope has a gap.
    let _repo_plain = sample_repo(repo_id, false);
    let built = build_production_review_report(
        &ReviewedPullRequest {
            code_repository_id: repo_id.to_string(),
            provider: CodeRepositoryType::GitHub,
            number: 7,
            is_from_fork: false,
            url: None,
        },
        None,
        &pr_details,
        &review_ctx,
        None,
        &changed,
        &RepositoryServices {
            repository: None,
            services: Vec::new(),
            gap: Some(RepositoryServicesGap::NoServiceMapped),
        },
        Findings {
            services: Vec::new(),
            exceptions: Vec::new(),
            operations: Vec::new(),
            hot_functions: Vec::new(),
            incidents: ProductionReviewIncidentsJson::default(),
            suspect_deploys: Vec::new(),
            slo_error_budget: None,
            suspect_commits: Vec::new(),
            unread_sections: Vec::new(),
        },
        Vec::new(),
        None,
        now,
    );
    assert_eq!(built.no_services_reason.as_deref(), Some("NoServiceMapped"));

    Ok(())
}

/// A runner with a review of a GitHub pull request claimed from its queue.
struct Claimed {
    _db: ou_testkit::TestPgDatabase,
    pool: sqlx::PgPool,
    runner: ProductionReviewRunner,
    run: ReviewRun,
}

impl Claimed {
    async fn new() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project_id = Uuid::new_v4();
        let code_repository_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(project_id)
        .bind(format!("acme-{project_id}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                   "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
               VALUES ($1, 1, $2, 'api', $3, 'GitHub', 'acme', 'api', 'main')"#,
        )
        .bind(code_repository_id)
        .bind(project_id)
        .bind(format!("api-{code_repository_id}"))
        .execute(&pool)
        .await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let llm = Arc::new(StubLlm {
            enabled: true,
            response_text: String::new(),
            calls: AtomicUsize::new(0),
        });
        let runner = make_runner(pool.clone(), service, llm);
        runner
            .queue
            .request(&ProductionReviewRequest {
                project_id,
                code_repository_id,
                pull_request_number: 7,
                pull_request_title: "Speed up the checkout".to_string(),
                head_sha: "a".repeat(40),
                is_from_fork: false,
                trigger: ProductionReviewTrigger::OneUptime,
                is_author_trusted: true,
                requested_by_login: None,
                requested_by_user_id: None,
                is_immediate: true,
                host: ReviewedHost::GitHub {
                    installation_id: "42".to_string(),
                    organization_name: "acme".to_string(),
                    repository_name: "api".to_string(),
                },
            })
            .await?;
        let run = runner.queue.claim_due(Utc::now(), &[]).await?;
        Ok(Some(Self {
            _db: db,
            pool,
            runner,
            run: run.ok_or("no review is due")?,
        }))
    }

    /// Whether it is taken for the review of a server that is gone.
    async fn is_silent(&self) -> Result<bool, sqlx::Error> {
        let since = Utc::now() - ChronoDuration::minutes(HEARTBEAT_TIMEOUT_MINUTES);
        Ok(!self.runner.queue.silent(since).await?.is_empty())
    }

    /// Nothing was heard of it for longer than that.
    async fn falls_silent(&self) -> Result<(), sqlx::Error> {
        sqlx::query(r#"UPDATE "AIRun" SET "lastHeartbeatAt" = $2 WHERE "_id" = $1"#)
            .bind(self.run.id)
            .bind(Utc::now() - ChronoDuration::minutes(HEARTBEAT_TIMEOUT_MINUTES + 1))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_review_is_heard_of_for_as_long_as_it_is_worked_on() -> TestResult {
    let Some(claimed) = Claimed::new().await? else {
        return Ok(());
    };
    let heartbeat = claimed
        .runner
        .queue
        .keep_alive(&claimed.run, Duration::from_millis(10));
    claimed.falls_silent().await?;
    let heard_of = async {
        while claimed.is_silent().await? {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<(), sqlx::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(30), heard_of).await??;

    // Its last word may be on its way still.
    drop(heartbeat);
    let silent = async {
        loop {
            claimed.falls_silent().await?;
            tokio::time::sleep(Duration::from_millis(100)).await;
            if claimed.is_silent().await? {
                return Ok::<(), sqlx::Error>(());
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), silent).await??;
    Ok(())
}

#[tokio::test]
async fn a_review_that_is_not_through_in_its_time_is_tried_again_a_little_later() -> TestResult {
    let Some(claimed) = Claimed::new().await? else {
        return Ok(());
    };
    let Claimed {
        pool, runner, run, ..
    } = &claimed;
    // It waits for the first thing it reads.
    let mut held = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "CodeRepository" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *held)
        .await?;
    runner.run_claimed(run, Duration::from_millis(50)).await;
    held.rollback().await?;

    let now = runner.queue.read(run.id).await?.ok_or("no review")?;
    assert_eq!(now.status.as_deref(), Some("Queued"));
    let failed_attempts = now.review().map(|review| review.failed_attempts());
    assert_eq!(failed_attempts, Some(1));
    let at = |minutes| Utc::now() + ChronoDuration::minutes(minutes);
    assert!(runner.queue.claim_due(at(1), &[]).await?.is_none());
    assert!(runner.queue.claim_due(at(3), &[]).await?.is_some());
    Ok(())
}
