//! The triage of an AI insight: tried again from its page, run on the project's telemetry, and
//! kept with its verdict.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ai::insight_scan::turns::{turn_of, PastGate, StillFound, Turns};
use ou_ai::insight_triage::start_waiting_triages;
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::report_text::report_summary;
use ou_ai::run_limits::PgAiRunLimitsReader;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{AiPipelineStore, LlmLogRecord, LlmLogStatus, PgAiPipelinesStore};
use ou_ai::telemetry_ai::lanes::TelemetryAiLane;
use ou_ai::{
    execute_queued_ai_run, AIBillingService, AlwaysSucceedCharger, LLMCompletionRequest,
    LLMCompletionResponse, LLMProviderConfig, LlmCompletionBackend, LlmError, LlmType,
    QueuedRunServices, StopReason,
};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    DbError, PgHookRegistry, PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::Row;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::support::{fixture, minutes_ago, Failure, Fixture, SeedRun, TestResult};

/// A triage as its prompt asks for it.
const REPORT: &str = "**Summary** — The gateway rejects expired sessions on purpose.

**Impact** — 12 of 4,000 requests in the last hour.

**Suggested next steps** — Log them at Debug in `gateway/session.ts`.

Classification: expected-denial";

/// The project's AI service: one answer, and what it was asked.
#[derive(Debug, Default)]
struct Answering {
    seen: Mutex<Vec<AiLogRequest>>,
}

#[async_trait]
impl ProjectLlm for Answering {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.model_name = Some("lab-model".to_string());
        self.seen.lock().push(request);
        Ok(AiLogResponse {
            content: REPORT.to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// The server's static provider, which no triage asks.
#[derive(Debug)]
struct Unasked;

#[async_trait]
impl LlmCompletionBackend for Unasked {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::Unanswered("not to be asked".to_string()))
    }
}

/// The AI routes, and a Project Owner's session.
struct App {
    router: Router,
    session: String,
    project: Uuid,
}

fn app(f: &Fixture, llm: Arc<Answering>) -> Result<App, Failure> {
    let resolver = Arc::new(InMemoryAuthResolver::new(["triage", "secret"].join("-")));
    resolver.add_project(ProjectAuthState {
        project_id: f.project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let user = Uuid::new_v4().to_string();
    resolver.set_user_tenant_permissions(
        user.clone(),
        f.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let session = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user,
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let state = AiState::with_pipeline_store(
        LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("static".to_string()),
            base_url: None,
            model_name: None,
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        Arc::new(AIBillingService::new(
            Arc::new(ou_cache::LocalCacheBackend::new(100)),
            Arc::new(AlwaysSucceedCharger),
        )),
        Arc::new(Unasked),
        // The routes read investigations through the model service, as the server's store does.
        Arc::new(PgAiPipelinesStore::with_service(
            f.pool.clone(),
            Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(f.pool.clone(), None)),
                PgServiceConfig::default(),
            )),
        )) as Arc<dyn AiPipelineStore>,
    )
    .with_auth_resolver(resolver as Arc<dyn AuthResolver>)
    .with_project_llm(llm as Arc<dyn ProjectLlm>);
    Ok(App {
        router: build_app_pipelines_router(Arc::new(state)),
        session,
        project: f.project,
    })
}

impl App {
    async fn post(&self, route: &str, insight: Uuid) -> Result<(StatusCode, Value), Failure> {
        let response = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(route)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, format!("Bearer {}", self.session))
                    .header("tenantid", self.project.to_string())
                    .body(Body::from(
                        json!({ "insightId": insight.to_string() }).to_string(),
                    ))?,
            )
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    async fn try_again(&self, insight: Uuid) -> Result<(StatusCode, Value), Failure> {
        self.post("/api/ai-insight/triage-try-again", insight).await
    }
}

impl Fixture {
    /// Claims the triage `run` and works it to its end, as the queue's worker does.
    async fn triage(&self, run: Uuid, llm: &Arc<Answering>, service: PgService) -> TestResult {
        sqlx::query(
            r#"UPDATE "AIRun" SET status = 'Running', "attemptCount" = 1, "startedAt" = now() WHERE "_id" = $1"#,
        )
        .bind(run)
        .execute(&self.pool)
        .await?;
        execute_queued_ai_run(
            &QueuedRunServices {
                pool: self.pool.clone(),
                clickhouse: None,
                project_llm: Arc::clone(llm) as Arc<dyn ProjectLlm>,
                run_limits: Arc::new(PgAiRunLimitsReader::new(self.pool.clone())),
                external_mcp: None,
                model_service: Some(Arc::new(service)),
                remediation: None,
                recording_sample_percent: 0,
            },
            Some(run),
            None,
            None,
        )
        .await?;
        Ok(())
    }

    /// An insight about a new exception, with a triage that ended as `status`.
    async fn insight(&self, status: &str) -> Result<(Uuid, Uuid, Uuid), Failure> {
        let exception: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "TelemetryException" (version, "projectId", "primaryEntityId", fingerprint, message, "errorClass", "errorClassSource")
               VALUES (1, $1, $3, $2, 'Session expired', 'unknown', 'default') RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(Uuid::new_v4().simple().to_string())
        // The service the exception was seen in.
        .bind(Uuid::new_v4())
        .fetch_one(&self.pool)
        .await?;
        let run = self
            .run(SeedRun {
                run_type: "Investigation",
                status,
                incident: None,
                attempts: 2,
                at: minutes_ago(3),
            })
            .await?;
        let insight: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity, fingerprint, title, "detailMarkdown", "serviceName", "telemetryExceptionId", evidence, "firstSeenAt", "lastSeenAt", "occurrenceCount", "triageAiRunId")
               VALUES (1, $1, 'NewException', 'ActionRequired', 'High', $2, 'New exception: Session expired', 'Seen 12 times in an hour.', 'gateway', $3, '{"exception": {"count": 12}}', $4, $4, 2, $5) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(Uuid::new_v4().simple().to_string())
        .bind(exception)
        .bind(Utc::now())
        .bind(run)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(r#"UPDATE "AIRun" SET "triggeredByAiInsightId" = $2 WHERE "_id" = $1"#)
            .bind(run)
            .bind(insight)
            .execute(&self.pool)
            .await?;
        Ok((insight, exception, run))
    }
}

#[tokio::test]
async fn a_triage_that_failed_is_tried_again_and_its_verdict_is_kept() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let llm = Arc::new(Answering::default());
    let app = app(&f, Arc::clone(&llm))?;
    let (insight, exception, failed) = f.insight("Error").await?;
    // What waits behind it: in its own service, in another one, and one that is over.
    let gateway = Uuid::new_v4();
    sqlx::query(r#"UPDATE "AIInsight" SET "telemetryServiceId" = $2 WHERE "_id" = $1"#)
        .bind(insight)
        .bind(gateway)
        .execute(&f.pool)
        .await?;
    for (title, service, status) in [
        ("Failing operation: POST /login", gateway, "Detected"),
        ("Failing operation: GET /cart", Uuid::new_v4(), "Detected"),
        ("Error in logs: no session", gateway, "Resolved"),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity, fingerprint, title, "detailMarkdown", "telemetryServiceId", evidence, "firstSeenAt", "lastSeenAt")
               VALUES (1, $1, 'TraceFailingOperation', $2, 'Medium', gen_random_uuid()::text, $3, 'Found.', $4, $5, NOW(), NOW())"#,
        )
        .bind(f.project)
        .bind(status)
        .bind(title)
        .bind(service)
        .bind(json!({ "relatedTo": insight }))
        .execute(&f.pool)
        .await?;
    }

    let (status, panel) = app.post("/api/ai-insight/triage-run", insight).await?;
    assert_eq!(status, StatusCode::OK, "{panel}");
    assert_eq!(
        (&panel["run"]["_id"], &panel["mayTryAgain"]),
        (&json!(failed.to_string()), &json!(true))
    );

    let (status, started) = app.try_again(insight).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let run = Uuid::parse_str(started["runId"].as_str().ok_or("runId")?)?;
    assert_ne!(run, failed);
    assert!(f.sent().await?.contains(&run.to_string()));
    // One at a time, whoever asks.
    let (status, refused) = app.try_again(insight).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!("This insight is being triaged already.")
    );

    sqlx::query(
        r#"UPDATE "Project" SET "autoArchiveNonActionableExceptions" = TRUE WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    // The server's service, with what follows a change of an exception.
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(f.pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(f.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            audit_emitter: Some(audit_log.clone()),
            ..PgServiceConfig::default()
        },
    );
    f.triage(run, &llm, service).await?;

    // One finding is one conversation: no summary is asked for that nobody reads.
    let asked = llm.seen.lock().clone();
    let [asked] = asked.as_slice() else {
        let features: Vec<&str> = asked.iter().map(|call| call.feature.as_str()).collect();
        return Err(format!("the model was asked {features:?}").into());
    };
    assert_eq!(asked.feature, "AI Insight Triage");
    let [system, question] = asked.messages.as_slice() else {
        return Err(format!("the model was told {:?}", asked.messages).into());
    };
    // It is asked for a triage's few lines about the finding, and told nothing of the report of
    // an incident's investigation.
    for part in [
        "Triage it for an engineer who has many findings to read",
        "Write your final answer in fewer than 100 words",
        "This run is READ-ONLY",
    ] {
        assert!(system.content.contains(part), "{part}: {}", system.content);
    }
    assert!(
        question
            .content
            .starts_with("A sensor watched this project's telemetry and filed the finding below"),
        "{}",
        question.content
    );
    for part in [
        "Title: New exception: Session expired",
        "Attributed service: gateway",
        "Seen 12 times in an hour.",
        // The titles of what is found in the same service with it, and of nothing else.
        "most likely of the same cause\n- Failing operation: POST /login\n\n## Raw evidence values\n- exception: {\"count\":12}",
    ] {
        assert!(
            question.content.contains(part),
            "{part}: {}",
            question.content
        );
    }
    for message in [system, question] {
        for of_an_incident in [
            "You have been woken",
            "a paged engineer",
            "A new signal has just been declared",
            "**Most likely root cause**",
            "**Ruled out**",
            "impact-numbers",
        ] {
            assert!(
                !message.content.contains(of_an_incident),
                "{of_an_incident}: {}",
                message.content
            );
        }
    }

    let row = sqlx::query(
        r#"SELECT i."triageSummaryMarkdown", i.classification, i."triageCompletedAt" IS NOT NULL AS done,
                  e."aiClassification", e."errorClass", e."errorClassSource", e."isArchived"
             FROM "AIInsight" i JOIN "TelemetryException" e ON e."_id" = $2 WHERE i."_id" = $1"#,
    )
    .bind(insight)
    .bind(exception)
    .fetch_one(&f.pool)
    .await?;
    // The page says who wrote it, what it is based on, and that it is to be checked.
    let kept: Option<String> = row.try_get("triageSummaryMarkdown")?;
    assert_eq!(
        kept.as_deref().and_then(report_summary).as_deref(),
        Some("The gateway rejects expired sessions on purpose.")
    );
    assert_eq!(
        kept,
        Some(format!(
            "## 🧠 AI — Insight Triage\n\n{REPORT}\n\n---\n*Investigated automatically by OneUptime AI — read-only, 0 queries run across your own telemetry using lab-model. This is an AI-generated first pass; verify before acting.*"
        ))
    );
    assert!(row.try_get::<bool, _>("done")?);
    for (column, value) in [
        ("classification", "expected-denial"),
        ("aiClassification", "expected-denial"),
        ("errorClass", "expected-denial"),
        ("errorClassSource", "ai"),
    ] {
        assert_eq!(
            row.try_get::<Option<String>, _>(column)?.as_deref(),
            Some(value),
            "{column}"
        );
    }
    // It is archived as by any other change: its activity and the audit log say so.
    assert!(row.try_get::<bool, _>("isArchived")?);
    let activity: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "activityType", "userId" FROM "TelemetryExceptionActivity" WHERE "telemetryExceptionId" = $1"#,
    )
    .bind(exception)
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(activity, vec![("Archived".to_string(), None)]);
    let recorded: Vec<(String, Value)> = (audit_log.updates().into_iter())
        .filter(|update| update.event.record_id == exception.to_string())
        .map(|update| (update.event.actor_type, update.after["isArchived"].clone()))
        .collect();
    assert_eq!(recorded, vec![("System".to_string(), json!(true))]);

    let (status, refused) = app.try_again(insight).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!("Only a triage that did not finish can be tried again.")
    );
    Ok(())
}

/// A triage reads the project's notes and then those of the rules that have the problem
/// investigated, and its activity says so. A rule that only fixes it adds none.
#[tokio::test]
async fn a_triage_reads_the_notes_of_the_rules_that_have_its_problem_investigated() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let llm = Arc::new(Answering::default());
    let (_, _, run) = f.insight("Queued").await?;
    sqlx::query(
        r#"UPDATE "Project" SET "enableExceptionInsights" = TRUE,
                  "aiContext" = 'Payments run on pg-main.' WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    for (name, investigates) in [("Sessions", true), ("Repairs", false)] {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, fixes, "aiContext")
               VALUES (1, $1, $2, 'Exception', $3, NOT $3, 'Notes of ' || $2)"#,
        )
        .bind(f.project)
        .bind(name)
        .bind(investigates)
        .execute(&f.pool)
        .await?;
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(f.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    f.triage(run, &llm, service).await?;

    let asked = llm.seen.lock().clone();
    let system = asked
        .first()
        .and_then(|call| call.messages.first())
        .map(|message| message.content.clone())
        .ok_or("the model was not asked")?;
    let notes = "<project_ai_context source=\"project\">\nPayments run on pg-main.\n</project_ai_context>\n\n<project_ai_context source=\"ai_rule\" rule=\"Sessions\">\nNotes of Sessions\n</project_ai_context>\n\n---\n\n";
    assert!(system.contains(notes), "{system}");
    assert!(!system.contains("Repairs"), "{system}");
    let said: Vec<String> = sqlx::query_scalar(
        r#"SELECT "resultSummary"->>'message' FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "resultSummary"->'aiContext' IS NOT NULL"#,
    )
    .bind(run)
    .fetch_all(&f.pool)
    .await?;
    let [said] = &said[..] else {
        return Err(format!("the notes are said once: {said:?}").into());
    };
    assert!(
        said.starts_with(
            "Read the project's AI context and the AI context of AI rule \"Sessions\" (about "
        ),
        "{said}"
    );
    Ok(())
}

/// What its triage finds to be expected asks for attention no longer, unless it is severe.
#[tokio::test]
async fn a_triage_that_finds_an_error_to_be_expected_has_it_only_noted() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let llm = Arc::new(Answering::default());
    for (severity, stands) in [("High", "ActionRequired"), ("Medium", "Detected")] {
        let (insight, _, run) = f.insight("Queued").await?;
        sqlx::query(r#"UPDATE "AIInsight" SET severity = $2 WHERE "_id" = $1"#)
            .bind(insight)
            .bind(severity)
            .execute(&f.pool)
            .await?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(f.pool.clone(), None)),
            PgServiceConfig::default(),
        );
        f.triage(run, &llm, service).await?;
        let kept: (String, Option<String>) = sqlx::query_as(
            r#"SELECT status, "humanVerdict" FROM "AIInsight"
                WHERE "_id" = $1 AND classification = 'expected-denial'"#,
        )
        .bind(insight)
        .fetch_one(&f.pool)
        .await?;
        assert_eq!(kept, (stands.to_string(), None), "{severity}");
    }
    Ok(())
}

/// An insight nobody triaged yet, of a service.
#[derive(Debug, Clone, Copy)]
struct Found<'a> {
    insight_type: &'a str,
    service: Option<Uuid>,
    severity: &'a str,
    /// How long ago it was first and last found, in minutes.
    first: i64,
    last: i64,
}

const NEW_EXCEPTION: Found<'static> = Found {
    insight_type: "NewException",
    service: None,
    severity: "High",
    first: 5,
    last: 5,
};

impl Fixture {
    async fn found(&self, found: Found<'_>) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity, fingerprint, title, "detailMarkdown", "telemetryServiceId", "firstSeenAt", "lastSeenAt")
               VALUES (1, $1, $2, 'ActionRequired', $3, $4, 'Found', 'Found.', $5, $6, $7) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(found.insight_type)
        .bind(found.severity)
        .bind(Uuid::new_v4().simple().to_string())
        .bind(found.service)
        .bind(minutes_ago(found.first))
        .bind(minutes_ago(found.last))
        .fetch_one(&self.pool)
        .await?)
    }

    /// What is still found after five hourly looks: the first read both, and those since then
    /// only what `comes`.
    async fn still_found(&self, lane: TelemetryAiLane, waits: &str, comes: &str) -> StillFound {
        let gates = [PastGate {
            services: vec![waits.to_string(), comes.to_string()],
            reads: 1,
        }];
        let mut turns = Turns::new(lane);
        let mut read = HashMap::from([(waits.to_string(), true), (comes.to_string(), true)]);
        for hours_ago in (1..=5).rev() {
            turns.note(minutes_ago(60 * hours_ago), &gates, &read, false);
            read.remove(waits);
        }
        let cache = LocalCacheBackend::new(10);
        turns.keep(&cache, self.project).await;
        StillFound::load(&cache, self.project).await
    }

    async fn service(&self, name: &str) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, $2, $2) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(name)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The insights with a triage queued.
    async fn triaged(&self) -> Result<Vec<Uuid>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "triggeredByAiInsightId" FROM "AIRun" WHERE status = 'Queued' AND "triggeredByAiInsightId" IS NOT NULL ORDER BY "createdAt", "_id""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn what_is_found_is_triaged_by_itself_as_its_products_rules_say() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    // Without rules, every exception still found is triaged once; nothing else is.
    let new = f.found(NEW_EXCEPTION).await?;
    f.found(Found {
        last: 60,
        first: 90,
        ..NEW_EXCEPTION
    })
    .await?;
    f.found(Found {
        insight_type: "ErrorLogSpike",
        ..NEW_EXCEPTION
    })
    .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        1
    );
    assert_eq!(f.triaged().await?, vec![new]);
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        0
    );
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Error'"#)
        .execute(&f.pool)
        .await?;

    // With rules, only what one that investigates matches, after its wait.
    let checkout = f.service("checkout").await?;
    let search = f.service("search").await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, fixes, criteria, "onlyIfOpenAfterMinutes")
           VALUES (1, $1, 'Checkout', 'Exception', TRUE, FALSE, $2, 10)"#,
    )
    .bind(f.project)
    .bind(json!({
        "schemaVersion": 1,
        "filterCondition": "All",
        "filters": [
            {"field": "services", "operator": "HasAnyOf", "value": [checkout.to_string()]},
            {"field": "serviceNamePattern", "operator": "StartsWith", "value": "check"},
        ],
    }))
    .execute(&f.pool)
    .await?;
    let old_enough = f
        .found(Found {
            service: Some(checkout),
            first: 12,
            ..NEW_EXCEPTION
        })
        .await?;
    for (service, first) in [(checkout, 5), (search, 12)] {
        f.found(Found {
            service: Some(service),
            first,
            ..NEW_EXCEPTION
        })
        .await?;
    }
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        1
    );
    assert_eq!(f.triaged().await?, vec![old_enough]);

    // Off for the project, nothing starts.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&f.pool)
        .await?;
    f.found(Found {
        service: Some(checkout),
        first: 12,
        ..NEW_EXCEPTION
    })
    .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        0
    );
    Ok(())
}

/// What is only noted has no triage, but for the suggestions about a product whose AI looks into
/// them: not a problem that did not last yet, and not a drift.
#[tokio::test]
async fn of_what_is_only_noted_the_products_suggestions_alone_are_triaged() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    sqlx::query(
        r#"UPDATE "Project" SET "enableAiInsights" = TRUE, "enableExceptionInsights" = TRUE,
                  "enableProfileInsights" = TRUE, "enableTraceInsights" = TRUE,
                  "enableLogInsights" = TRUE, "enableMetricInsights" = TRUE WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let mut suggestions = Vec::new();
    for (insight_type, severity, is_triaged) in [
        ("NewException", "High", false),
        ("ErrorLogSpike", "High", false),
        ("TraceSlowOperation", "High", false),
        ("LogErrorPattern", "Medium", false),
        ("MetricDrift", "Low", false),
        ("DataDrift", "Low", false),
        ("ExceptionMissingStackTrace", "Low", true),
        ("ProfileHotspot", "Low", true),
        ("TraceMissingTracing", "Low", true),
        ("LogNoisyPattern", "Low", true),
        ("MetricHistogramBuckets", "Low", true),
    ] {
        let insight = f
            .found(Found {
                insight_type,
                severity,
                ..NEW_EXCEPTION
            })
            .await?;
        if is_triaged {
            suggestions.push(insight);
        }
    }
    sqlx::query(r#"UPDATE "AIInsight" SET status = 'Detected'"#)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        suggestions.len() as u64
    );
    let mut triaged = f.triaged().await?;
    triaged.sort();
    suggestions.sort();
    assert_eq!(triaged, suggestions);

    // Once they ask for attention, every one of them but the drifts is triaged.
    sqlx::query(
        r#"UPDATE "AIInsight" SET status = 'ActionRequired'
            WHERE severity <> 'Low'"#,
    )
    .execute(&f.pool)
    .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        4
    );
    Ok(())
}

#[tokio::test]
async fn what_needs_no_triage_stands_in_front_of_no_other_and_fifty_run_at_a_time() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    // More than one statement reads, worse than the new one, and not found any more.
    for _ in 0..60 {
        f.found(Found {
            severity: "Critical",
            last: 60,
            first: 90,
            ..NEW_EXCEPTION
        })
        .await?;
    }
    let new = f.found(NEW_EXCEPTION).await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        1
    );
    assert_eq!(f.triaged().await?, vec![new]);

    // Fifty are on their way at a time; the others follow as those end.
    for _ in 0..60 {
        f.found(NEW_EXCEPTION).await?;
    }
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        49
    );
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        0
    );
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Completed'"#)
        .execute(&f.pool)
        .await?;
    sqlx::query(
        r#"UPDATE "AIInsight" SET "triageCompletedAt" = now() WHERE "triageAiRunId" IS NOT NULL"#,
    )
    .execute(&f.pool)
    .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        11
    );
    Ok(())
}

/// A rule that names one service has a new finding there investigated in the next look, whatever
/// else waits: the findings of other services, those that wait behind another one, and those whose
/// investigation failed.
#[tokio::test]
async fn a_new_finding_a_rule_wants_is_triaged_behind_sixty_others() -> TestResult {
    for others in ["another service's", "behind another", "failed"] {
        let f = ou_testkit::or_skip!(fixture().await?);
        let payments = f.service("payments").await?;
        let search = f.service("search").await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, fixes, criteria)
               VALUES (1, $1, 'Payments', 'Exception', TRUE, FALSE, $2)"#,
        )
        .bind(f.project)
        .bind(json!({
            "schemaVersion": 1,
            "filterCondition": "All",
            "filters": [
                {"field": "services", "operator": "HasAnyOf", "value": [payments.to_string()]},
            ],
        }))
        .execute(&f.pool)
        .await?;
        let service = Some(if others == "another service's" {
            search
        } else {
            payments
        });
        for _ in 0..60 {
            f.found(Found {
                severity: "Critical",
                service,
                ..NEW_EXCEPTION
            })
            .await?;
        }
        match others {
            "behind another" => {
                sqlx::query(r#"UPDATE "AIInsight" SET status = 'Detected', evidence = $1"#)
                    .bind(json!({ "relatedTo": Uuid::new_v4() }))
                    .execute(&f.pool)
                    .await?;
            }
            "failed" => {
                assert_eq!(
                    start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
                    50
                );
                sqlx::query(r#"UPDATE "AIRun" SET status = 'Error'"#)
                    .execute(&f.pool)
                    .await?;
                assert_eq!(
                    start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
                    10
                );
                sqlx::query(r#"UPDATE "AIRun" SET status = 'Error'"#)
                    .execute(&f.pool)
                    .await?;
            }
            _ => {}
        }
        let new = f
            .found(Found {
                service: Some(payments),
                ..NEW_EXCEPTION
            })
            .await?;
        assert_eq!(
            start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
            1,
            "{others}"
        );
        assert_eq!(f.triaged().await?, vec![new], "{others}");
    }
    Ok(())
}

/// Fifty triages of one product hold up those of no other, and what AI Insights finds has its
/// first triage in the look that follows, however many are on their way.
#[tokio::test]
async fn each_product_has_its_own_share_of_the_triages() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    sqlx::query(
        r#"UPDATE "Project" SET "enableLogInsights" = TRUE, "enableAiInsights" = TRUE WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let noisy = Found {
        insight_type: "LogNoisyPattern",
        severity: "Critical",
        ..NEW_EXCEPTION
    };
    for _ in 0..60 {
        f.found(noisy).await?;
    }
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        50
    );
    let exception = f.found(NEW_EXCEPTION).await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        1
    );
    assert!(f.triaged().await?.contains(&exception));

    let spike = Found {
        insight_type: "ErrorLogSpike",
        ..NEW_EXCEPTION
    };
    for _ in 0..60 {
        f.found(spike).await?;
    }
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        60
    );
    let new = f.found(spike).await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        1
    );
    assert!(f.triaged().await?.contains(&new));
    // One that failed is tried again as places come free.
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Error' WHERE "triggeredByAiInsightId" = $1"#)
        .bind(new)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        0
    );
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Completed' WHERE status = 'Queued'"#)
        .execute(&f.pool)
        .await?;
    sqlx::query(r#"UPDATE "AIInsight" SET "triageCompletedAt" = now() WHERE "_id" <> $1"#)
        .bind(new)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_pull_request_that_waits_for_its_verdict_has_its_problem_triaged() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    // Traces opens its pull requests on its own; its one rule fixes without asking, and
    // investigates nothing.
    sqlx::query(
        r#"UPDATE "Project" SET "enableTraceInsights" = TRUE, "enableAutomaticTraceRemediation" = TRUE
            WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, fixes, "executionMode")
           VALUES (1, $1, 'Fix traces', 'Trace', FALSE, TRUE, 'FullAuto')"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    // A failing operation's pull request waits for the verdict: it is triaged. A slow one's
    // waits for none: it is not.
    let failing = f
        .found(Found {
            insight_type: "TraceFailingOperation",
            ..NEW_EXCEPTION
        })
        .await?;
    f.found(Found {
        insight_type: "TraceSlowOperation",
        ..NEW_EXCEPTION
    })
    .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        1
    );
    assert_eq!(f.triaged().await?, vec![failing]);

    // With the product opening none on its own, the rule's fix waits for nothing.
    sqlx::query(
        r#"UPDATE "Project" SET "enableAutomaticTraceRemediation" = FALSE WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    f.found(Found {
        insight_type: "TraceFailingOperation",
        ..NEW_EXCEPTION
    })
    .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn what_ai_insights_looks_for_is_triaged_until_three_triages_failed() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    sqlx::query(
        r#"UPDATE "Project" SET "enableAiInsights" = TRUE, "enableExceptionInsights" = FALSE WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let low = f
        .found(Found {
            severity: "Low",
            ..NEW_EXCEPTION
        })
        .await?;
    let high = f
        .found(Found {
            insight_type: "ErrorLogSpike",
            ..NEW_EXCEPTION
        })
        .await?;
    for failed in 0..3 {
        assert_eq!(
            start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
            2,
            "after {failed}"
        );
        if failed == 0 {
            assert_eq!(f.triaged().await?, vec![high, low], "the most severe first");
        }
        sqlx::query(r#"UPDATE "AIRun" SET status = 'Error' WHERE status = 'Queued'"#)
            .execute(&f.pool)
            .await?;
    }
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn no_insight_is_triaged_while_what_looks_for_it_is_off() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let app = app(&f, Arc::new(Answering::default()))?;
    let (insight, _, _) = f.insight("Stale").await?;
    sqlx::query(
        r#"UPDATE "Project" SET "enableExceptionInsights" = FALSE, "enableAiInsights" = FALSE WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let (status, refused) = app.try_again(insight).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        refused["message"]
            .as_str()
            .is_some_and(|text| text.starts_with("AI Insights is switched off for this project")),
        "{refused}"
    );
    // AI Insights works on it as well, while Exceptions' own AI is off.
    sqlx::query(r#"UPDATE "Project" SET "enableAiInsights" = TRUE WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&f.pool)
        .await?;
    let (status, started) = app.try_again(insight).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    Ok(())
}

/// More services have a problem than a look reads, so they take turns. A problem in one that
/// waits for its turn is still there; one that the last looks came to and did not find is not.
#[tokio::test]
async fn a_problem_in_a_service_that_waits_for_its_turn_is_still_investigated() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    sqlx::query(r#"UPDATE "Project" SET "enableTraceInsights" = TRUE WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&f.pool)
        .await?;
    let waits = f.service("checkout").await?;
    let comes = f.service("search").await?;
    let slow = Found {
        insight_type: "TraceSlowOperation",
        first: 300,
        last: 300,
        ..NEW_EXCEPTION
    };
    let in_waiting = f
        .found(Found {
            service: Some(waits),
            ..slow
        })
        .await?;
    f.found(Found {
        service: Some(comes),
        ..slow
    })
    .await?;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &StillFound::default()).await?,
        0
    );

    let (waits, comes) = (waits.to_string(), comes.to_string());
    let still_found = f.still_found(TelemetryAiLane::Trace, &waits, &comes).await;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &still_found).await?,
        1
    );
    assert_eq!(f.triaged().await?, vec![in_waiting]);
    Ok(())
}

/// Of a service's metrics each takes its own turn: what waits is the metric.
#[tokio::test]
async fn a_problem_of_a_metric_that_waits_for_its_turn_is_still_investigated() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    sqlx::query(r#"UPDATE "Project" SET "enableMetricInsights" = TRUE WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&f.pool)
        .await?;
    let checkout = f.service("checkout").await?;
    let metrics = ["cart.items", "payment.amount"];
    let mut insights = Vec::new();
    for metric in metrics {
        let insight = f
            .found(Found {
                insight_type: "MetricHighCardinality",
                service: Some(checkout),
                first: 300,
                last: 300,
                ..NEW_EXCEPTION
            })
            .await?;
        sqlx::query(r#"UPDATE "AIInsight" SET "metricName" = $2 WHERE "_id" = $1"#)
            .bind(insight)
            .bind(metric)
            .execute(&f.pool)
            .await?;
        insights.push(insight);
    }
    let [waits, comes] = metrics.map(|metric| turn_of(&checkout.to_string(), Some(metric)));
    let still_found = f.still_found(TelemetryAiLane::Metric, &waits, &comes).await;
    assert_eq!(
        start_waiting_triages(&f.starter(), f.project, &still_found).await?,
        1
    );
    assert_eq!(f.triaged().await?, insights[..1]);
    Ok(())
}
