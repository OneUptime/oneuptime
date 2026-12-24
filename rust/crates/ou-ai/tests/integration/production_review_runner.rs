//! A production review done end to end over live PostgreSQL and a GitLab of the test's own
//! (Node's `ProductionReviewRunner.test.ts`): a merge request asked for in Code is read, reviewed
//! against what production knows of its repository, said in one note on it, and kept on its task;
//! one OneUptime started on its own with nothing to say posts nothing; a closed one, or one whose
//! repository turned reviews off, is not reviewed and says why.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::change_impact::{ChangeWindowStats, NewExceptionType};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_fix::telemetry_scope::{RepositoryServices, RepositoryServicesGap};
use ou_ai::code_task::readiness::ResolvableRepository;
use ou_ai::production_review::findings::FindingsReads;
use ou_ai::production_review::host::ProductionReviewHosts;
use ou_ai::production_review::queue::{
    ProductionReviewQueue, ProductionReviewRequest, ReviewedHost,
};
use ou_ai::production_review::report::ProductionReviewDataImpactJson;
use ou_ai::production_review::report::ProductionReviewTrigger;
use ou_ai::production_review::repository_profile::{
    CodeLocation, ProfiledFunction, RepositoryProfile, RepositoryReads, ServiceOperation,
    ServiceTraffic,
};
use ou_ai::production_review::runner::{
    DataReads, LeakFile, LeakReviewInput, LeakReviewResult, ProductionReviewRunner,
    SensitiveDataInput,
};
use ou_ai::production_review::scope::{ProductionReviewScope, RumApplicationFacts, ScopeReads};
use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakJson, ProductionReviewSensitiveDataJson,
};
use ou_ai::recent_changes::{ChangeTelemetry, RecordedChange};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_cache::redis_semaphore;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_code_host::hosts::types::CodeHostChangedFile;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_runtime::job_places::WaitsOutside;
use ou_runtime::StartupGate;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::sync::{Notify, Semaphore};
use tokio::time::timeout;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SOON: Duration = Duration::from_secs(60);

/// A GitLab of the test's own: each answer to the first request whose method and address hold
/// its key; anything else a 404. What was asked is kept, with its body.
#[derive(Debug, Default)]
struct GitLab {
    answers: Vec<(CodeHostHttpMethod, String, u16, String)>,
    asked: Mutex<Vec<(CodeHostHttpMethod, String, Option<Value>)>>,
    /// What happens as a request arrives, once: its method, and what its address holds.
    happens: Mutex<Option<(CodeHostHttpMethod, &'static str, Happens)>>,
}

#[derive(Debug, Clone)]
enum Happens {
    /// The server that asks shuts down.
    ServerShutsDown(StartupGate),
    /// It gets no answer any more, and the test is told.
    NoAnswer(Arc<Notify>),
}

impl GitLab {
    fn new(answers: Vec<(CodeHostHttpMethod, String, u16, Value)>) -> Arc<Self> {
        Arc::new(Self {
            answers: answers
                .into_iter()
                .map(|(method, key, status, body)| (method, key, status, body.to_string()))
                .collect(),
            ..Self::default()
        })
    }

    /// Has `happens` happen as a request of `method` to an address that holds `key` arrives.
    fn at(&self, method: CodeHostHttpMethod, key: &'static str, happens: Happens) -> TestResult {
        *self.happens.lock().map_err(|_| "poisoned")? = Some((method, key, happens));
        Ok(())
    }

    /// How many requests of `method` were sent to an address whose path ends with `path`.
    fn asked_at(&self, method: CodeHostHttpMethod, path: &str) -> usize {
        self.asked
            .lock()
            .map(|asked| {
                asked
                    .iter()
                    .filter(|(asked, url, _)| {
                        *asked == method
                            && url.split('?').next().unwrap_or_default().ends_with(path)
                    })
                    .count()
            })
            .unwrap_or_default()
    }

    fn bodies(&self, method: CodeHostHttpMethod, key: &str) -> Vec<Value> {
        self.asked
            .lock()
            .map(|asked| {
                asked
                    .iter()
                    .filter(|(asked, url, _)| *asked == method && url.contains(key))
                    .map(|(_, _, body)| body.clone().unwrap_or(Value::Null))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[async_trait]
impl CodeHostTransport for GitLab {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push((
                request.method,
                request.url.clone(),
                request
                    .body
                    .as_deref()
                    .and_then(|body| serde_json::from_str(body).ok()),
            ));
        }
        let happens = self.happens.lock().ok().and_then(|mut happens| {
            happens
                .take_if(|(method, key, _)| *method == request.method && request.url.contains(*key))
        });
        match happens {
            Some((_, _, Happens::ServerShutsDown(gate))) => {
                gate.begin_shutdown();
                // No answer is there at once.
                tokio::task::yield_now().await;
            }
            Some((_, _, Happens::NoAnswer(asked))) => {
                asked.notify_one();
                std::future::pending::<()>().await;
            }
            None => {}
        }
        let (status, body) = self
            .answers
            .iter()
            .find(|(method, key, _, _)| {
                *method == request.method && request.url.contains(key.as_str())
            })
            .map_or((404, "{}".to_string()), |(_, _, status, body)| {
                (*status, body.clone())
            });
        Ok(CodeHostHttpResponse::new(status, body, BTreeMap::new()))
    }
}

/// No service runs the repository's code: production has nothing to say of it.
#[derive(Debug)]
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

/// Production's telemetry, never read here: no service runs the code.
#[derive(Debug)]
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

/// OneUptime AI, never asked here: production says nothing.
#[derive(Debug)]
struct NoModel;

#[async_trait]
impl ProjectLlm for NoModel {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData(
            "The model is not asked in this test.".to_string(),
        ))
    }
}

/// A model that takes its time over some reviews.
#[derive(Debug)]
struct SlowModel {
    reviews: Vec<Uuid>,
    /// One for each time it was asked about them.
    asked: Semaphore,
    /// Closed until it answers.
    answers: Semaphore,
}

impl SlowModel {
    fn over(reviews: &[Uuid]) -> Arc<Self> {
        Arc::new(Self {
            reviews: reviews.to_vec(),
            asked: Semaphore::new(0),
            answers: Semaphore::new(0),
        })
    }

    async fn read(&self, review: Uuid) {
        if self.reviews.contains(&review) {
            self.asked.add_permits(1);
            // Whoever waits for a real one keeps nobody from the database either.
            let _answers = self.answers.acquire().outside().await;
        }
    }

    /// Waits until it was asked about `reviews` of them.
    async fn is_asked_about(&self, reviews: u32) -> TestResult {
        let _asked = timeout(SOON, self.asked.acquire_many(reviews)).await??;
        Ok(())
    }

    fn answer(&self) {
        self.answers.add_permits(1);
    }
}

/// Data Security of the test's own: one point on the change, worded again by OneUptime AI.
#[derive(Debug, Default)]
struct OnePoint {
    leak_reads: Mutex<usize>,
    asked_private: Mutex<Vec<bool>>,
    model: Option<Arc<SlowModel>>,
}

impl OnePoint {
    fn worded_by(model: &Arc<SlowModel>) -> Arc<Self> {
        Arc::new(Self {
            model: Some(Arc::clone(model)),
            ..Self::default()
        })
    }
}

#[async_trait]
impl DataReads for OnePoint {
    async fn data_impact(
        &self,
        _project_id: Uuid,
        _files: &[CodeHostChangedFile],
        _service_ids: &[Uuid],
        _now: DateTime<Utc>,
    ) -> Result<Vec<ProductionReviewDataImpactJson>, String> {
        Ok(Vec::new())
    }

    async fn sensitive_data(
        &self,
        input: SensitiveDataInput<'_>,
    ) -> Result<ProductionReviewSensitiveDataJson, String> {
        let is_private = input.privacy.is_private().await;
        if let Ok(mut asked) = self.asked_private.lock() {
            asked.push(is_private);
        }
        Ok(ProductionReviewSensitiveDataJson {
            points: vec![ProductionReviewLeakJson {
                key: "telemetry:src/a.ts:email".to_string(),
                kind: "TelemetryWrite".to_string(),
                check_id: "SD-TELEMETRY-001".to_string(),
                path: "src/a.ts".to_string(),
                line: 1,
                subject: "email".to_string(),
                sensitivity: "Confidential".to_string(),
                severity: "High".to_string(),
                text: "The rules' words.".to_string(),
                fix: "Mask it.".to_string(),
                ..ProductionReviewLeakJson::default()
            }],
            ..ProductionReviewSensitiveDataJson::default()
        })
    }

    fn leak_input_hash(
        &self,
        pull_request_title: &str,
        points: &[ProductionReviewLeakJson],
        files: &[LeakFile],
    ) -> String {
        format!("{pull_request_title}:{}:{}", points.len(), files.len())
    }

    async fn leak_review(&self, input: LeakReviewInput<'_>) -> LeakReviewResult {
        if let Ok(mut reads) = self.leak_reads.lock() {
            *reads += 1;
        }
        if let Some(model) = &self.model {
            model.read(input.ai_run_id).await;
        }
        let mut section = input.section.clone();
        for point in &mut section.points {
            point.text = "OneUptime AI's words.".to_string();
            point.is_ai_worded = true;
        }
        section.is_ai_read = true;
        LeakReviewResult {
            section,
            note: None,
        }
    }
}

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    project_id: Uuid,
    repository_id: Uuid,
    queue: ProductionReviewQueue,
}

async fn harness(is_review_enabled: bool) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Runner Co', $2)"#)
        .bind(project_id)
        .bind(format!("runner-{project_id}"))
        .execute(&pool)
        .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let connection_id = Uuid::new_v4();
    let connection: Map<String, Value> = json!({
        "_id": connection_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example.com",
        "accountLogin": "oneuptime-bot",
        "credentials": json!({ "token": "connection-token-0001", "username": "oneuptime-bot" }).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    service
        .create(
            ou_db_pg::metadata::find_table("CodeRepositoryConnection").ok_or("no table")?,
            connection,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let repository_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
             "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
             "codeRepositoryConnectionId", "isProductionReviewEnabled")
           VALUES ($1, 1, $2, 'shop', $3, 'GitLab', 'acme', 'shop', 'main', $4, $5)"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .bind(format!("shop-{repository_id}"))
    .bind(connection_id)
    .bind(is_review_enabled)
    .execute(&pool)
    .await?;
    Ok(Some(Harness {
        _db: db,
        queue: ProductionReviewQueue::new(pool.clone(), redis_semaphore::Semaphore::in_process()),
        pool,
        service,
        project_id,
        repository_id,
    }))
}

impl Harness {
    fn runner_reading(&self, gitlab: Arc<GitLab>, data: Arc<OnePoint>) -> ProductionReviewRunner {
        self.runner(gitlab).with_data_reads(data)
    }

    fn runner(&self, gitlab: Arc<GitLab>) -> ProductionReviewRunner {
        let hosts = ProductionReviewHosts::new(Arc::clone(&self.service))
            .with_code_hosts(CodeHosts::new(Arc::clone(&self.service), gitlab));
        ProductionReviewRunner::new(
            self.pool.clone(),
            self.queue.clone(),
            hosts,
            Arc::new(ProductionReviewScope::new(Arc::new(NoServices))),
            Arc::new(RepositoryProfile::new(Arc::new(NoTelemetry), None)),
            Arc::new(FindingsReads::new(self.pool.clone(), None)),
            Arc::new(NoModel),
            "https://oneuptime.example.com/dashboard",
            "OneUptime",
        )
    }

    async fn ask(
        &self,
        trigger: ProductionReviewTrigger,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        self.ask_about(12, trigger).await
    }

    async fn ask_about(
        &self,
        pull_request_number: u64,
        trigger: ProductionReviewTrigger,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let run = self
            .queue
            .request(&ProductionReviewRequest {
                project_id: self.project_id,
                code_repository_id: self.repository_id,
                pull_request_number,
                pull_request_title: "Mask the email".to_string(),
                head_sha: "c".repeat(40),
                is_from_fork: false,
                trigger,
                is_author_trusted: true,
                requested_by_login: None,
                requested_by_user_id: None,
                is_immediate: true,
                host: ReviewedHost::CodeHost {
                    provider: ou_code_host::kind::CodeRepositoryType::GitLab,
                    pull_request_url: None,
                },
            })
            .await?;
        Ok(run.id)
    }

    /// How many reviews have this status.
    async fn with_status(&self, status: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT count(*) FROM "AIRun" WHERE "status" = $1"#)
            .bind(status)
            .fetch_one(&self.pool)
            .await
    }

    /// Waits until the review `id` is done.
    async fn is_done(&self, id: Uuid) -> TestResult {
        timeout(SOON, async {
            while self.run_row(id).await?.0 != "Completed" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<(), Box<dyn std::error::Error>>(())
        })
        .await?
    }

    /// Nothing was heard of the server of the review `id` for `minutes`.
    async fn silent_for(&self, id: Uuid, minutes: i64) -> TestResult {
        sqlx::query(r#"UPDATE "AIRun" SET "lastHeartbeatAt" = $2 WHERE "_id" = $1"#)
            .bind(id)
            .bind(Utc::now() - chrono::Duration::minutes(minutes))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn run_row(
        &self,
        id: Uuid,
    ) -> Result<(String, String, Value, Value), Box<dyn std::error::Error>> {
        let row = sqlx::query(
            r#"SELECT "status", "errorMessage", "taskContext", "taskOutcome" FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok((
            row.try_get::<String, _>("status")?,
            row.try_get::<Option<String>, _>("errorMessage")?
                .unwrap_or_default(),
            row.try_get::<Option<Value>, _>("taskContext")?
                .unwrap_or(Value::Null),
            row.try_get::<Option<Value>, _>("taskOutcome")?
                .unwrap_or(Value::Null),
        ))
    }
}

/// Has `runner` do the reviews that are due. How many it began at once.
async fn review_due(runner: &ProductionReviewRunner) -> Result<usize, Box<dyn std::error::Error>> {
    let begun = runner.begin_due_reviews().await?;
    timeout(SOON, runner.finish()).await?;
    Ok(begun)
}

fn open_merge_request() -> Value {
    merge_request(12)
}

/// The open merge request `number`.
fn merge_request(number: u64) -> Value {
    json!({
        "iid": number, "title": "Mask the email", "state": "opened",
        "web_url": format!("https://gitlab.example.com/acme/shop/-/merge_requests/{number}"),
        "author": { "username": "ada", "id": 7 }, "sha": "c".repeat(40),
        "source_branch": "fix-email", "target_branch": "main",
        "source_project_id": 3, "target_project_id": 3, "changes_count": "1"
    })
}

fn gitlab_with(merge_request: Value) -> Arc<GitLab> {
    let mut answers = answers_about(12, merge_request);
    answers.push(the_project());
    GitLab::new(answers)
}

/// A GitLab with these open merge requests.
fn gitlab_with_open(numbers: &[u64]) -> Arc<GitLab> {
    let mut answers: Vec<_> = numbers
        .iter()
        .flat_map(|number| answers_about(*number, merge_request(*number)))
        .collect();
    answers.push(the_project());
    GitLab::new(answers)
}

/// What GitLab answers about the merge request `number`.
fn answers_about(
    number: u64,
    merge_request: Value,
) -> Vec<(CodeHostHttpMethod, String, u16, Value)> {
    let at = |path: &str| format!("/merge_requests/{number}{path}");
    vec![
        (
            CodeHostHttpMethod::Get,
            at("/diffs"),
            200,
            json!([{ "old_path": "src/a.ts", "new_path": "src/a.ts", "diff": "@@ -1 +1 @@\n-a\n+b\n" }]),
        ),
        (CodeHostHttpMethod::Get, at(""), 200, merge_request),
        (
            CodeHostHttpMethod::Post,
            at("/notes"),
            201,
            json!({ "id": 900 }),
        ),
        (
            CodeHostHttpMethod::Put,
            at("/notes/900"),
            200,
            json!({ "id": 900 }),
        ),
    ]
}

/// What it answers about their project, whose address begins each of theirs.
fn the_project() -> (CodeHostHttpMethod, String, u16, Value) {
    (
        CodeHostHttpMethod::Get,
        "/projects/acme%2Fshop".to_string(),
        200,
        json!({ "visibility": "private" }),
    )
}

#[tokio::test]
async fn a_merge_request_asked_for_in_code_is_reviewed_said_in_one_note_and_kept_on_its_task(
) -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let gitlab = gitlab_with(open_merge_request());
    let runner = h.runner(Arc::clone(&gitlab));
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    assert_eq!(review_due(&runner).await?, 1);

    let (status, error, context, outcome) = h.run_row(task).await?;
    assert_eq!((status.as_str(), error.as_str()), ("Completed", ""));
    let report = &outcome["productionReview"];
    assert_eq!(report["pullRequest"]["number"], json!(12));
    assert_eq!(
        report["pullRequest"]["url"],
        json!("https://gitlab.example.com/acme/shop/-/merge_requests/12")
    );
    assert_eq!(report["trigger"], json!("OneUptime"));
    assert_eq!(report["noServicesReason"], json!("NoServiceMapped"));
    assert_eq!(report["posting"], json!("Review"));
    assert_eq!(report["isPublicRepository"], json!(false));
    // What this server does not read yet is said unread, never found empty.
    assert_eq!(report["unreadSections"], json!(["Data", "SensitiveData"]));
    assert_eq!(
        outcome["summary"],
        json!("Nothing in production runs through this merge request's changes.")
    );
    // One note on the merge request, the review in its words, kept for the next review.
    let notes = gitlab.bodies(CodeHostHttpMethod::Post, "/merge_requests/12/notes");
    assert_eq!(notes.len(), 1);
    let body = notes[0]["body"].as_str().unwrap_or_default();
    assert!(
        body.starts_with("<!-- oneuptime-production-review -->"),
        "{body}"
    );
    assert!(body.contains("Production has nothing to say about this merge request yet: no service OneUptime monitors is known to run this repository's code."), "{body}");
    assert!(
        body.contains("Updated when the merge request changes."),
        "{body}"
    );
    assert_eq!(context["productionReview"]["commentId"], json!(900));
    assert_eq!(
        context["productionReview"]["commentPosting"],
        json!("Review")
    );
    assert_eq!(
        context["productionReview"]["reviewedHeadSha"],
        json!("c".repeat(40))
    );
    Ok(())
}

#[tokio::test]
async fn a_review_oneuptime_started_with_nothing_to_say_posts_nothing() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let gitlab = gitlab_with(open_merge_request());
    let runner = h.runner(Arc::clone(&gitlab));
    let task = h.ask(ProductionReviewTrigger::PullRequestChanged).await?;
    assert_eq!(review_due(&runner).await?, 1);
    let (status, _, _, outcome) = h.run_row(task).await?;
    assert_eq!(status, "Completed");
    assert_eq!(outcome["productionReview"]["posting"], json!("None"));
    assert!(gitlab.bodies(CodeHostHttpMethod::Post, "/notes").is_empty());
    Ok(())
}

#[tokio::test]
async fn a_closed_merge_request_or_a_repository_that_turned_reviews_off_is_not_reviewed(
) -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let mut closed = open_merge_request();
    closed["state"] = json!("closed");
    let gitlab = gitlab_with(closed);
    let runner = h.runner(Arc::clone(&gitlab));
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    review_due(&runner).await?;
    let (status, error, _, _) = h.run_row(task).await?;
    assert_eq!(
        (status.as_str(), error.as_str()),
        (
            "Completed",
            "The merge request is closed, so it was not reviewed."
        )
    );
    assert!(gitlab.bodies(CodeHostHttpMethod::Post, "/notes").is_empty());

    let Some(off) = harness(false).await? else {
        return Ok(());
    };
    let gitlab = gitlab_with(open_merge_request());
    let runner = off.runner(Arc::clone(&gitlab));
    let task = off.ask(ProductionReviewTrigger::PullRequestChanged).await?;
    review_due(&runner).await?;
    let (_, error, _, _) = off.run_row(task).await?;
    assert_eq!(
        error,
        "Production review was turned off for this repository before this review started."
    );
    Ok(())
}

#[tokio::test]
async fn a_host_that_cannot_be_read_is_tried_again_then_the_review_ends_saying_what_starts_a_new_one(
) -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    // GitLab answers nothing it is asked: every read fails.
    let gitlab = GitLab::new(vec![(
        CodeHostHttpMethod::Get,
        "/merge_requests/12".to_string(),
        503,
        json!({}),
    )]);
    let runner = h.runner(Arc::clone(&gitlab));
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    review_due(&runner).await?;
    let (status, _, context, _) = h.run_row(task).await?;
    assert_eq!(status, "Queued");
    assert_eq!(context["productionReview"]["failedAttempts"], json!(1));
    Ok(())
}

#[tokio::test]
async fn the_sensitive_data_section_is_read_by_oneuptime_ai_once_for_the_same_points_and_diff(
) -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let gitlab = gitlab_with(open_merge_request());
    let data = Arc::new(OnePoint::default());
    let runner = h.runner_reading(Arc::clone(&gitlab), Arc::clone(&data));
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    assert_eq!(review_due(&runner).await?, 1);
    let (status, _, context, outcome) = h.run_row(task).await?;
    assert_eq!(status, "Completed");
    let section = &outcome["productionReview"]["sensitiveData"];
    assert_eq!(section["isAiRead"], json!(true));
    assert_eq!(section["points"][0]["text"], json!("OneUptime AI's words."));
    // Read: nothing of the two sections is said unread.
    assert_eq!(outcome["productionReview"]["unreadSections"], json!([]));
    assert_eq!(
        context["productionReview"]["sensitiveDataAiInputHash"],
        json!("Mask the email:1:1")
    );
    assert_eq!(context["productionReview"]["aiReadsToday"], json!(1));
    // The host was asked whether the repository is private, once.
    assert_eq!(*data.asked_private.lock().map_err(|_| "poisoned")?, [true]);
    assert_eq!(
        gitlab.asked_at(CodeHostHttpMethod::Get, "/projects/acme%2Fshop"),
        1
    );

    // Asked again with the same points and diff: the last read is kept, none is made.
    h.ask(ProductionReviewTrigger::OneUptime).await?;
    assert_eq!(review_due(&runner).await?, 1);
    let (_, _, context, outcome) = h.run_row(task).await?;
    assert_eq!(*data.leak_reads.lock().map_err(|_| "poisoned")?, 1);
    assert_eq!(
        outcome["productionReview"]["sensitiveData"]["points"][0]["text"],
        json!("OneUptime AI's words.")
    );
    assert_eq!(context["productionReview"]["aiReadsToday"], json!(1));
    // The note on the merge request was edited in place.
    assert_eq!(
        gitlab
            .bodies(CodeHostHttpMethod::Put, "/merge_requests/12/notes/900")
            .len(),
        1
    );
    Ok(())
}

/// The server was killed after it wrote the note, and before the check: the next one takes the
/// review up once nothing was heard of the first for twelve minutes (#18708).
#[tokio::test]
async fn a_review_left_running_by_a_server_that_is_gone_is_done_by_the_next_one() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "CodeRepository" SET "isProductionReviewFailOnLeakEnabled" = TRUE"#)
        .execute(&h.pool)
        .await?;
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    let gitlab = gitlab_with(open_merge_request());
    let asked = Arc::new(Notify::new());
    gitlab.at(
        CodeHostHttpMethod::Post,
        "/statuses/",
        Happens::NoAnswer(Arc::clone(&asked)),
    )?;
    let server = h.runner_reading(gitlab, Arc::new(OnePoint::default()));
    assert_eq!(server.begin_due_reviews().await?, 1);
    timeout(SOON, asked.notified()).await?;

    // Until then it may be at work still.
    let gitlab = gitlab_with(open_merge_request());
    let next = h.runner_reading(Arc::clone(&gitlab), Arc::new(OnePoint::default()));
    h.silent_for(task, 11).await?;
    assert_eq!(review_due(&next).await?, 0);
    assert_eq!(h.run_row(task).await?.0, "Running");

    h.silent_for(task, 13).await?;
    assert_eq!(review_due(&next).await?, 1);
    let (status, error, context, outcome) = h.run_row(task).await?;
    assert_eq!((status.as_str(), error.as_str()), ("Completed", ""));
    assert_eq!(outcome["productionReview"]["posting"], json!("Review"));
    assert_eq!(context["productionReview"]["failedAttempts"], json!(0));
    // Its check, and the one note, which the first server wrote.
    let requests = |method, key| gitlab.bodies(method, key).len();
    assert_eq!(requests(CodeHostHttpMethod::Post, "/statuses/"), 1);
    assert_eq!(requests(CodeHostHttpMethod::Put, "/notes/900"), 1);
    assert_eq!(requests(CodeHostHttpMethod::Post, "/notes"), 0);
    Ok(())
}

#[tokio::test]
async fn a_review_no_server_gets_through_ends_saying_what_starts_a_new_one() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    // Only status pages are switched on, so none is done in between.
    let code_is_off = ServerProducts::new(Arc::clone(&h.service), "status-pages", false);
    let runner = h
        .runner(gitlab_with(open_merge_request()))
        .with_server_products(code_is_off);
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    for status in ["Queued", "Error"] {
        assert!(
            h.queue.claim_due(Utc::now(), &[]).await?.is_some(),
            "{status}"
        );
        h.silent_for(task, 13).await?;
        assert_eq!(review_due(&runner).await?, 0);
        assert_eq!(h.run_row(task).await?.0, status);
    }
    assert_eq!(
        h.run_row(task).await?.1,
        "OneUptime could not finish this production review, even after trying again. A push to the merge request, or Review again, starts a new one."
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_shuts_down_hands_back_the_review_it_reads_for() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    let gate = StartupGate::new("OneUptime", "postgres");
    let gitlab = gitlab_with(open_merge_request());
    gitlab.at(
        CodeHostHttpMethod::Get,
        "/merge_requests/12/diffs",
        Happens::ServerShutsDown(gate.clone()),
    )?;
    let server = h.runner(Arc::clone(&gitlab)).with_gate(gate);
    review_due(&server).await?;
    let (status, _, context, _) = h.run_row(task).await?;
    assert_eq!(status, "Queued");
    // That is no failure of the review.
    assert_eq!(context["productionReview"]["failedAttempts"], Value::Null);

    // This server begins none any more; the next one does it at once.
    assert_eq!(review_due(&server).await?, 0);
    assert!(gitlab.bodies(CodeHostHttpMethod::Post, "/notes").is_empty());
    let gitlab = gitlab_with(open_merge_request());
    let next = h.runner(Arc::clone(&gitlab));
    assert_eq!(review_due(&next).await?, 1);
    assert_eq!(h.run_row(task).await?.0, "Completed");
    let notes = gitlab.bodies(CodeHostHttpMethod::Post, "/merge_requests/12/notes");
    assert_eq!(notes.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_server_that_shuts_down_ends_the_review_it_posts_and_begins_no_other() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    let gate = StartupGate::new("OneUptime", "postgres");
    let gitlab = gitlab_with_open(&[12, 13]);
    gitlab.at(
        CodeHostHttpMethod::Post,
        "/merge_requests/12/notes",
        Happens::ServerShutsDown(gate.clone()),
    )?;
    let server = h.runner(Arc::clone(&gitlab)).with_gate(gate);
    assert_eq!(server.begin_due_reviews().await?, 1);
    let waits = h.ask_about(13, ProductionReviewTrigger::OneUptime).await?;
    timeout(SOON, server.finish()).await?;
    let (status, _, context, _) = h.run_row(task).await?;
    assert_eq!(status, "Completed");
    assert_eq!(context["productionReview"]["commentId"], json!(900));
    assert_eq!(review_due(&server).await?, 0);
    assert_eq!(h.run_row(waits).await?.0, "Queued");
    Ok(())
}

/// A review waits for its model for as long as the model's provider gives it. It holds up no other
/// of its project meanwhile, and a server that stops waits for it no longer (#20555).
#[tokio::test]
async fn a_review_that_waits_for_its_model_holds_up_no_other_and_no_stop() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let waits = h.ask(ProductionReviewTrigger::OneUptime).await?;
    let model = SlowModel::over(&[waits]);
    let gate = StartupGate::new("OneUptime", "postgres");
    let gitlab = gitlab_with_open(&[12, 13]);
    let server = h
        .runner_reading(Arc::clone(&gitlab), OnePoint::worded_by(&model))
        .with_gate(gate.clone());
    assert_eq!(server.begin_due_reviews().await?, 1);
    model.is_asked_about(1).await?;

    let other = h.ask_about(13, ProductionReviewTrigger::OneUptime).await?;
    assert_eq!(server.begin_due_reviews().await?, 1);
    h.is_done(other).await?;
    assert_eq!(h.run_row(waits).await?.0, "Running");

    gate.begin_shutdown();
    timeout(SOON, server.finish()).await?;
    let (status, _, context, _) = h.run_row(waits).await?;
    assert_eq!(status, "Queued");
    assert_eq!(context["productionReview"]["failedAttempts"], Value::Null);
    let notes = ["/merge_requests/12/notes", "/merge_requests/13/notes"]
        .map(|notes| gitlab.bodies(CodeHostHttpMethod::Post, notes).len());
    assert_eq!(notes, [0, 1]);
    Ok(())
}

#[tokio::test]
async fn a_project_has_five_reviews_at_work_at_once_and_the_next_begins_as_one_ends() -> TestResult
{
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let numbers = [12, 13, 14, 15, 16, 17, 18];
    let mut reviews = Vec::new();
    for number in numbers {
        let review = h.ask_about(number, ProductionReviewTrigger::OneUptime);
        reviews.push(review.await?);
    }
    let model = SlowModel::over(&reviews);
    let server = h.runner_reading(gitlab_with_open(&numbers), OnePoint::worded_by(&model));
    assert_eq!(server.begin_due_reviews().await?, 5);
    model.is_asked_about(5).await?;
    // The others stay in the queue, where another server may take them.
    assert_eq!(server.begin_due_reviews().await?, 0);
    assert_eq!(h.with_status("Queued").await?, 2);

    model.answer();
    timeout(SOON, server.finish()).await?;
    assert_eq!(h.with_status("Completed").await?, 7);
    Ok(())
}

/// Nothing was heard of the first server for so long that another one did its review.
#[tokio::test]
async fn a_review_that_another_server_took_over_is_not_posted_again() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let task = h.ask(ProductionReviewTrigger::OneUptime).await?;
    let model = SlowModel::over(&[task]);
    let gitlab = gitlab_with(open_merge_request());
    let first = h.runner_reading(Arc::clone(&gitlab), OnePoint::worded_by(&model));
    assert_eq!(first.begin_due_reviews().await?, 1);
    model.is_asked_about(1).await?;

    h.silent_for(task, 13).await?;
    let gitlab_of_next = gitlab_with(open_merge_request());
    let next = h.runner_reading(Arc::clone(&gitlab_of_next), Arc::new(OnePoint::default()));
    assert_eq!(review_due(&next).await?, 1);
    let done = h.run_row(task).await?;
    assert_eq!(done.0, "Completed");

    model.answer();
    timeout(SOON, first.finish()).await?;
    assert_eq!(h.run_row(task).await?, done);
    let notes = [&gitlab, &gitlab_of_next].map(|gitlab| {
        gitlab.bodies(CodeHostHttpMethod::Post, "/notes").len()
            + gitlab.bodies(CodeHostHttpMethod::Put, "/notes").len()
    });
    assert_eq!(notes, [0, 1]);
    Ok(())
}
