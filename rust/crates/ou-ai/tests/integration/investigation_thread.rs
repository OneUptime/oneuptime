//! Asking OneUptime AI under an incident's or alert's investigation (#14462), on PostgreSQL:
//! each button's request with the body the Dashboard sends (`useInvestigationConversation.ts`),
//! the keys it reads back, the rows the box is drawn from, what the model is told of the
//! record, and Node's refusals.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_ai::ask_ai::{CHAT_TITLE_FEATURE, INVESTIGATION_THREAD_FEATURE, STOPPED_BY_USER_TEXT};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::memory::InMemoryAiStore;
use ou_ai::store::{
    AiPipelineStore, LlmLogRecord, LlmLogStatus, LlmProviderRecord, LlmProviderStore,
    PgAiPipelinesStore,
};
use ou_ai::*;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{
    DbError, PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::cluster_behind_a_runner::{cluster_with_a_runner, sent_to};
use crate::commands_of_a_run::{play_agents, prints, PODS};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

const SEND: &str = "/api/ai-investigation/conversation/send-message";
const DECIDE: &str = "/api/ai-investigation/conversation/respond-to-approval";
const STOP: &str = "/api/ai-investigation/conversation/cancel-run";
const VIEW: &str = "/api/ai-investigation/conversation";
/// What a scripted answer begins with to call a tool: "CALL:<tool> <arguments>".
const CALL: &str = "CALL:";

/// The project's AI service: records every call, calls a tool when the script says so, and
/// answers the rest in turn; with a gate, each call waits for a permit first.
#[derive(Debug, Default)]
struct ScriptedProjectLlm {
    seen: Mutex<Vec<AiLogRequest>>,
    answers: Mutex<VecDeque<Option<&'static str>>>,
    gate: Option<Arc<tokio::sync::Semaphore>>,
}

#[async_trait]
impl ProjectLlm for ScriptedProjectLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        // Its answer is this call's, whether or not anyone still waits for it.
        let next = self.answers.lock().pop_front();
        self.seen.lock().push(request.clone());
        if let Some(gate) = &self.gate {
            gate.acquire()
                .await
                .map_err(|error| DbError::Database(error.to_string()))?
                .forget();
        }
        let (content, tool_calls) = match next {
            // A scripted `None` calls the tool.
            Some(None) => (
                "",
                Some(vec![LLMToolCall {
                    id: "call-1".to_string(),
                    name: "query_monitors".to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                }]),
            ),
            // "CALL:<tool> <arguments>" calls that tool with those arguments.
            Some(Some(answer)) if answer.starts_with(CALL) => {
                let (tool, arguments) = answer[CALL.len()..]
                    .split_once(' ')
                    .unwrap_or((&answer[CALL.len()..], "{}"));
                (
                    "",
                    Some(vec![LLMToolCall {
                        id: format!("call-{tool}"),
                        name: tool.to_string(),
                        arguments: serde_json::from_str::<Value>(arguments)
                            .ok()
                            .and_then(|value| value.as_object().cloned())
                            .unwrap_or_default(),
                        arguments_parse_error: None,
                    }]),
                )
            }
            Some(Some(answer)) => (answer, None),
            None => ("Nothing more to add.", None),
        };
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 120;
        log.completion_tokens = 20;
        Ok(AiLogResponse {
            content: content.to_string(),
            stop_reason: Some(if tool_calls.is_some() {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }),
            tool_calls,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// The server's static provider, which no thread asks.
#[derive(Debug)]
struct Unasked;

#[async_trait]
impl LlmCompletionBackend for Unasked {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::Unanswered(
            "the static provider must not be asked".to_string(),
        ))
    }
}

/// A person, as their browser sends them.
#[derive(Debug, Clone, Copy)]
struct Person {
    id: Uuid,
    project: Uuid,
}

struct Fixture {
    pool: PgPool,
    app: Router,
    resolver: Arc<InMemoryAuthResolver>,
    llm: Arc<ScriptedProjectLlm>,
    project: Uuid,
    /// "Priya Nair", a Project Owner.
    priya: Person,
    /// "Sam", a Project Member: may read the incident, not OneUptime AI's runs.
    sam: Person,
    /// An owner of another project.
    outsider: Person,
    incident: Uuid,
}

async fn one(pool: &PgPool, sql: &'static str, project: Uuid, text: &str) -> Result<Uuid, Failure> {
    Ok(sqlx::query_scalar(sql)
        .bind(project)
        .bind(text)
        .fetch_one(pool)
        .await?)
}

async fn seed_project(pool: &PgPool, name: &str, ai_context: &str) -> Result<Uuid, Failure> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "enableAi", "aiContext")
           VALUES (1, $1, $2, TRUE, NULLIF($3, '')) RETURNING "_id""#,
    )
    .bind(name)
    .bind(format!("thread-{}", Uuid::new_v4().simple()))
    .bind(ai_context)
    .fetch_one(pool)
    .await?)
}

async fn fixture(
    pool: PgPool,
    answers: Vec<Option<&'static str>>,
    gate: Option<Arc<tokio::sync::Semaphore>>,
    has_provider: bool,
) -> Result<Fixture, Failure> {
    fixture_with(pool, answers, gate, has_provider, false).await
}

/// The same, its records made through a service with the models' own hooks, as a server's.
async fn fixture_with(
    pool: PgPool,
    answers: Vec<Option<&'static str>>,
    gate: Option<Arc<tokio::sync::Semaphore>>,
    has_provider: bool,
    hooked: bool,
) -> Result<Fixture, Failure> {
    crate::shared_reads::install();
    let project = seed_project(&pool, "Shop", "Payments run on pg-main.").await?;
    let other_project = seed_project(&pool, "Other", "").await?;
    let resolver = Arc::new(InMemoryAuthResolver::new(
        ["thread", "jwt", "secret"].join("-"),
    ));
    for id in [project, other_project] {
        resolver.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let mut people = Vec::new();
    for (name, project, permission) in [
        ("Priya Nair", project, "ProjectOwner"),
        ("Sam", project, "ProjectMember"),
        ("Otto", other_project, "ProjectOwner"),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", version, email, slug, name) VALUES ($1, 1, $2, $2, $3)"#,
        )
        .bind(id)
        .bind(format!("thread-{id}@example.test"))
        .bind(name)
        .execute(&pool)
        .await?;
        resolver.set_user_tenant_permissions(
            id.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow(permission)],
            },
            Vec::new(),
        );
        people.push(Person { id, project });
    }

    // The incident: numbered, with a severity, a state, a monitor and a label.
    let state = one(
        &pool,
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
           VALUES (1, $1, 'Investigating', $2, '#ef4444', 1, TRUE) RETURNING "_id""#,
        project,
        "investigating",
    )
    .await?;
    let severity = one(
        &pool,
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', $2, '#ef4444', 1) RETURNING "_id""#,
        project,
        "sev1",
    )
    .await?;
    let incident: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix")
           VALUES (1, $1, 'Checkout API down', $2, '5xx from eu-west-1', $3, $4, 42, 'INC-42') RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("incident-{}", Uuid::new_v4().simple()))
    .bind(state)
    .bind(severity)
    .fetch_one(&pool)
    .await?;
    let label = one(
        &pool,
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color) VALUES (1, $1, 'prod', $2, '#000000') RETURNING "_id""#,
        project,
        "prod",
    )
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(incident)
        .bind(label)
        .execute(&pool)
        .await?;

    let llm = Arc::new(ScriptedProjectLlm {
        seen: Mutex::default(),
        answers: Mutex::new(answers.into()),
        gate,
    });
    let mut hooks = PgHookRegistry::new();
    if hooked {
        ou_model_hooks::register_model_hooks(
            &mut hooks,
            &ou_model_hooks::ModelHookDeps::new().with_postgres(pool.clone()),
        )?;
    }
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let providers = Arc::new(InMemoryAiStore::new());
    if has_provider {
        providers.put_provider(LlmProviderRecord {
            id: Uuid::new_v4(),
            project_id: None,
            name: Some("Global provider".to_string()),
            llm_type: Some("OpenAI".to_string()),
            api_key: Some("sk-global".to_string()),
            model_name: Some("gpt-5.1".to_string()),
            is_global_llm: true,
            ..LlmProviderRecord::default()
        });
    }
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let state = AiState::with_pipeline_store(
        LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: None,
            base_url: None,
            model_name: None,
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger))),
        Arc::new(Unasked),
        Arc::new(PgAiPipelinesStore::with_service(pool.clone(), service))
            as Arc<dyn AiPipelineStore>,
    )
    .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
    .with_project_llm(Arc::clone(&llm) as Arc<dyn ProjectLlm>)
    .with_llm_provider_store(providers as Arc<dyn LlmProviderStore>);
    Ok(Fixture {
        pool,
        app: build_app_pipelines_router(Arc::new(state)),
        resolver,
        llm,
        project,
        priya: people[0],
        sam: people[1],
        outsider: people[2],
        incident,
    })
}

impl Fixture {
    /// A request about the incident, as the box sends it.
    async fn post(
        &self,
        who: Person,
        route: &str,
        data: Value,
    ) -> Result<(StatusCode, Value), Failure> {
        let mut body = json!({ "subjectType": "incident", "subjectId": self.incident.to_string() });
        if let (Some(body), Some(data)) = (body.as_object_mut(), data.as_object()) {
            body.extend(data.clone());
        }
        let session = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: who.id.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let request = Request::builder()
            .method(Method::POST)
            .uri(route)
            .header(header::AUTHORIZATION, format!("Bearer {session}"))
            .header("tenantid", who.project.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// A question that is taken, and the ids it answers.
    async fn ask(&self, who: Person, content: &str) -> Result<Value, Failure> {
        let (status, reply) = self
            .post(
                who,
                SEND,
                json!({
                    "content": content,
                    "permissionMode": "AutoRun",
                    "language": "de",
                    "timezone": "Europe/Berlin",
                }),
            )
            .await?;
        if status != StatusCode::OK {
            return Err(format!("{SEND} answered {status}: {reply}").into());
        }
        Ok(reply)
    }

    /// The thread, once nothing in it is being answered.
    async fn settled(&self, who: Person) -> Result<Value, Failure> {
        for _ in 0..400 {
            let (status, view) = self.post(who, VIEW, json!({})).await?;
            if status != StatusCode::OK {
                return Err(format!("{VIEW} answered {status}: {view}").into());
            }
            if view["isBusy"] == json!(false) {
                return Ok(view);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err("the thread is still busy".into())
    }

    /// Why a request was refused.
    async fn refusal(
        &self,
        who: Person,
        route: &str,
        data: Value,
    ) -> Result<(StatusCode, String), Failure> {
        let (status, reply) = self.post(who, route, data).await?;
        let words = reply["message"]
            .as_str()
            .ok_or_else(|| format!("{route} refused nothing: {status} {reply}"))?;
        Ok((status, words.to_string()))
    }
}

fn uuid_of(reply: &Value, key: &str) -> Result<Uuid, Failure> {
    Ok(Uuid::parse_str(
        reply[key].as_str().ok_or(format!("no {key} in {reply}"))?,
    )?)
}

/// An AI rule that investigates incidents with `criteria`, and its notes.
async fn seed_rule(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    criteria: Value,
    ai_context: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, criteria, "aiContext")
           VALUES (1, $1, $2, 'Incident', TRUE, $3, $4)"#,
    )
    .bind(project)
    .bind(name)
    .bind(criteria)
    .bind(ai_context)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responders_ask_in_one_thread_about_what_was_investigated() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        vec![
            None,
            Some("The checkout monitor is offline [C1]."),
            Some("Yes: scale the pool."),
        ],
        None,
        true,
    )
    .await?;
    // Its investigation has run, and posted its report.
    let investigation: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt", "completedAt")
           VALUES (1, $1, 'Investigation', 'Completed', $2, now() - interval '2 minutes', now() - interval '1 minute') RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(f.incident)
    .fetch_one(&f.pool)
    .await?;
    sqlx::query(
        r##"INSERT INTO "IncidentFeed" (version, "projectId", "incidentId", "incidentFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt", "aiRunId")
           VALUES (1, $1, $2, 'RootCause', 'The connection pool is exhausted [C1].', '#000000', now(), $3)"##,
    )
    .bind(f.project)
    .bind(f.incident)
    .bind(investigation)
    .execute(&f.pool)
    .await?;
    // Two AI rules with notes: one for what this incident says, one for another's.
    let says = |text: &str| {
        json!({
            "schemaVersion": 1,
            "filterCondition": "All",
            "filters": [{ "field": "titlePattern", "operator": "Contains", "value": text }],
        })
    };
    seed_rule(
        &f.pool,
        f.project,
        "Checkout",
        says("checkout"),
        "Checkout is three services.",
    )
    .await?;
    seed_rule(
        &f.pool,
        f.project,
        "Search",
        says("search"),
        "Search is one service.",
    )
    .await?;

    let asked = f.ask(f.priya, "  Which monitors are down?  ").await?;
    let conversation = uuid_of(&asked, "conversationId")?;
    let run = uuid_of(&asked, "aiRunId")?;
    let view = f.settled(f.priya).await?;
    assert_eq!(view["conversationId"], asked["conversationId"]);
    let messages = view["messages"].as_array().cloned().unwrap_or_default();
    assert_eq!(messages.len(), 2, "{view}");
    assert_eq!(messages[0]["_id"], asked["userMessageId"]);
    assert_eq!(
        messages[0]["contentInMarkdown"],
        json!("Which monitors are down?")
    );
    assert_eq!(messages[0]["author"]["name"], json!("Priya Nair"));
    assert_eq!(messages[1]["_id"], asked["assistantMessageId"]);
    assert_eq!(messages[1]["status"], json!("Completed"));
    assert_eq!(
        messages[1]["contentInMarkdown"],
        json!("The checkout monitor is offline [C1].")
    );
    assert_eq!(messages[1]["citations"][0]["id"], json!("C1"));

    // The thread is the incident's, and of no one person: not in anyone's Ask AI history.
    let thread = sqlx::query(
        r#"SELECT title, "incidentId", "createdByUserId", "pageContext" FROM "AIConversation" WHERE "_id" = $1"#,
    )
    .bind(conversation)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(
        thread.try_get::<Option<String>, _>("title")?.as_deref(),
        Some("Incident INC-42: Checkout API down")
    );
    assert_eq!(
        thread.try_get::<Option<Uuid>, _>("incidentId")?,
        Some(f.incident)
    );
    assert_eq!(thread.try_get::<Option<Uuid>, _>("createdByUserId")?, None);
    let page: Option<Value> = thread.try_get("pageContext")?;
    assert_eq!(
        page.unwrap_or_default()["entityTitle"],
        json!("INC-42 Checkout API down")
    );

    // What the model is told: the notes first, the record, its report without its markers.
    let seen = f.llm.seen.lock().clone();
    assert_eq!(seen.len(), 2);
    for call in &seen {
        assert_eq!(call.feature, INVESTIGATION_THREAD_FEATURE);
        assert_eq!(call.user_id, Some(f.priya.id));
        assert_eq!(call.ai_run_id, Some(run));
        assert!(!call.store_content_previews);
    }
    let system = seen[0].messages[0].content.clone();
    assert!(
        system.contains("<project_ai_context source=\"project\">\nPayments run on pg-main.\n</project_ai_context>\n\n<project_ai_context source=\"ai_rule\" rule=\"Checkout\">\nCheckout is three services.\n</project_ai_context>"),
        "{system}"
    );
    assert!(!system.contains("Search is one service."), "{system}");
    for part in [
        "working alongside the responders on Incident INC-42 \"Checkout API down\"",
        "Description: 5xx from eu-west-1\nSeverity: Sev1\nCurrent state: Investigating",
        "Labels: prod",
        "<investigation_report>\nThe connection pool is exhausted.\n</investigation_report>",
        "German",
    ] {
        assert!(system.contains(part), "no {part:?} in {system}");
    }
    assert_eq!(
        seen[0]
            .messages
            .last()
            .map(|message| message.content.as_str()),
        Some("[Priya Nair asks]\nWhich monitors are down?")
    );
    let notes: Value = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog'"#,
    )
    .bind(run)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(
        notes["aiContext"]["parts"][1]["ruleName"],
        json!("Checkout")
    );

    // A colleague asks next, in the same thread, and the model knows what was said.
    let again = f.ask(f.sam, "Can we scale it?").await?;
    assert_eq!(again["conversationId"], asked["conversationId"]);
    let view = f.settled(f.sam).await?;
    assert_eq!(view["messages"].as_array().map(Vec::len), Some(4));
    assert_eq!(view["messages"][2]["author"]["name"], json!("Sam"));
    let seen = f.llm.seen.lock().clone();
    let last = seen.last().ok_or("no call")?;
    let said: Vec<&str> = last.messages[1..]
        .iter()
        .map(|message| message.content.as_str())
        .collect();
    assert_eq!(said.len(), 3, "{said:?}");
    assert_eq!(said[0], "[Priya Nair asks]\nWhich monitors are down?");
    assert!(
        said[1].starts_with("The checkout monitor is offline."),
        "{said:?}"
    );
    assert_eq!(said[2], "[Sam asks]\nCan we scale it?");
    // A thread is named after its record, never by a model.
    assert!(seen.iter().all(|call| call.feature != CHAT_TITLE_FEATURE));
    let threads: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIConversation""#)
        .fetch_one(&f.pool)
        .await?;
    assert_eq!(threads, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_question_is_answered_at_a_time_and_anyone_in_the_thread_stops_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let f = fixture(
        pool,
        vec![Some("Too late."), Some("Two monitors are down.")],
        Some(Arc::clone(&gate)),
        true,
    )
    .await?;
    assert_eq!(
        f.refusal(f.sam, STOP, json!({})).await?,
        (
            StatusCode::BAD_REQUEST,
            "OneUptime AI is not answering anything.".to_string()
        )
    );

    let asked = f.ask(f.priya, "Which monitors are down?").await?;
    let (_, view) = f.post(f.sam, VIEW, json!({})).await?;
    assert_eq!(view["isBusy"], json!(true));
    assert_eq!(view["activeRun"]["aiRunId"], asked["aiRunId"]);
    assert_eq!(
        f.refusal(f.sam, SEND, json!({ "content": "And now?" })).await?.1,
        "OneUptime AI is still answering a question in this thread. Ask again as soon as it finishes, or stop it."
    );

    // Sam stops what Priya asked, once the model was asked.
    for _ in 0..200 {
        if !f.llm.seen.lock().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(f.llm.seen.lock().len(), 1);
    let (status, stopped) = f.post(f.sam, STOP, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(
        stopped,
        json!({ "aiRunId": asked["aiRunId"], "cancelled": true })
    );
    // The model's answer, when it comes, changes nothing.
    gate.add_permits(1);
    let view = f.settled(f.priya).await?;
    assert_eq!(view["messages"][1]["status"], json!("Cancelled"));
    assert_eq!(
        view["messages"][1]["contentInMarkdown"],
        json!(STOPPED_BY_USER_TEXT)
    );

    gate.add_permits(1);
    f.ask(f.sam, "Which monitors are down?").await?;
    let view = f.settled(f.sam).await?;
    assert_eq!(
        view["messages"][3]["contentInMarkdown"],
        json!("Two monitors are down.")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn questions_and_decisions_are_refused_in_nodes_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone(), Vec::new(), None, true).await?;
    let question = json!({ "content": "Why?" });

    // Someone of another project is not told the incident exists.
    for (route, data) in [
        (SEND, question.clone()),
        (STOP, json!({})),
        (
            DECIDE,
            json!({ "assistantMessageId": Uuid::new_v4().to_string(), "approved": true }),
        ),
    ] {
        let (status, words) = f.refusal(f.outsider, route, data).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route}: {words}");
        assert_eq!(
            words, "Incident not found (or you do not have access to it).",
            "{route}"
        );
    }
    for (data, words) in [
        (json!({}), "content is required."),
        (json!({ "content": 5 }), "content is required."),
        (
            json!({ "content": "   " }),
            "Please type a question or a request.",
        ),
        (
            json!({ "content": "x".repeat(8_001) }),
            "That message is too long. Keep it under 8000 characters.",
        ),
    ] {
        assert_eq!(
            f.refusal(f.priya, SEND, data).await?,
            (StatusCode::BAD_REQUEST, words.to_string())
        );
    }
    for (data, words) in [
        (json!({}), "assistantMessageId is required."),
        (
            json!({ "assistantMessageId": Uuid::new_v4().to_string() }),
            "This conversation has no messages yet.",
        ),
    ] {
        assert_eq!(f.refusal(f.priya, DECIDE, data).await?.1, words);
    }

    // An answer Node left waiting for an approval: it is not decided here, and can be stopped.
    let thread: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIConversation" (version, "projectId", "incidentId", title) VALUES (1, $1, $2, 'Incident INC-42') RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(f.incident)
    .fetch_one(&pool)
    .await?;
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "conversationId", "userId")
           VALUES (1, $1, 'Chat', 'WaitingForApproval', $2, $3) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(thread)
    .bind(f.priya.id)
    .fetch_one(&pool)
    .await?;
    let message: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIConversationMessage" (version, "projectId", "conversationId", "userId", role, status, "aiRunId", "toolActions")
           VALUES (1, $1, $2, $3, 'Assistant', 'WaitingForApproval', $4, $5) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(thread)
    .bind(f.priya.id)
    .bind(run)
    .bind(json!([{ "id": "a1", "toolName": "acknowledge_incident", "status": "Pending", "requiresApproval": true }]))
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        f.refusal(f.sam, SEND, question.clone()).await?.1,
        "OneUptime AI is waiting for someone to approve or deny an action in this thread. Decide on it (or stop it) before asking something new."
    );
    let decide = |id: Uuid, decided: bool| {
        let mut data = json!({ "assistantMessageId": id.to_string() });
        if decided {
            data["decisions"] = json!([{ "toolCallId": "a1", "approved": true }]);
        }
        data
    };
    for (data, words) in [
        (
            decide(Uuid::new_v4(), true),
            "Message not found in this conversation.",
        ),
        (
            decide(message, false),
            "Provide either a `decisions` array or an `approved` boolean.",
        ),
    ] {
        assert_eq!(
            f.refusal(f.sam, DECIDE, data).await?,
            (StatusCode::BAD_REQUEST, words.to_string())
        );
    }
    let (status, stopped) = f.post(f.sam, STOP, json!({})).await?;
    assert_eq!(
        (status, &stopped["cancelled"]),
        (StatusCode::OK, &json!(true))
    );
    assert_eq!(
        f.refusal(f.sam, DECIDE, decide(message, true)).await?.1,
        "This answer is no longer waiting for approval."
    );

    // Nothing asks a model while AI is off for the project.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&pool)
        .await?;
    let (status, words) = f.refusal(f.priya, SEND, question.clone()).await?;
    assert_eq!(
        (status, words.as_str()),
        (StatusCode::BAD_REQUEST, AI_DISABLED_MESSAGE)
    );
    assert!(f.llm.seen.lock().is_empty());

    // Nor without a model to ask.
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, Vec::new(), None, false).await?;
    assert_eq!(
        f.refusal(f.priya, SEND, question).await?.1,
        "No AI model is set up for this project yet. Add one in Project Settings → AI → LLM Providers, then ask again."
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_responder_approves_an_action_and_it_runs_as_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool.clone(),
        vec![
            Some("CALL:set_up_website_monitoring {\"address\":\"status.example.com\"}"),
            Some("status.example.com is monitored now."),
        ],
        None,
        true,
        true,
    )
    .await?;
    for (name, operational, offline, priority) in
        [("Operational", true, false, 1), ("Offline", false, true, 2)]
    {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", "isOfflineState", priority)
               VALUES (1, $1, $2, $3, '#22c55e', $4, $5, $6)"#,
        )
        .bind(f.project)
        .bind(name)
        .bind(format!("{name}-{}", Uuid::new_v4().simple()))
        .bind(operational)
        .bind(offline)
        .bind(priority)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'High', $2, '#f97316', 1)"#,
    )
    .bind(f.project)
    .bind(format!("high-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;

    // Asked in Auto-run, the thread's default: a setup action still waits for a responder.
    f.ask(f.priya, "Monitor status.example.com too.").await?;
    let mut view = Value::Null;
    for _ in 0..400 {
        let (status, seen) = f.post(f.priya, VIEW, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{seen}");
        view = seen;
        if view["messages"][1]["status"] == json!("WaitingForApproval") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(view["isBusy"], json!(true), "{view}");
    let answer = &view["messages"][1];
    assert_eq!(answer["status"], json!("WaitingForApproval"), "{view}");
    assert_eq!(answer["toolActions"][0]["status"], json!("Pending"));
    assert_eq!(
        answer["toolActions"][0]["title"],
        json!("Set up monitoring for status.example.com")
    );
    let message = answer["_id"].as_str().unwrap_or_default().to_string();

    // Another responder decides: the monitor is made as them.
    let (status, decided) = f
        .post(
            f.sam,
            DECIDE,
            json!({ "assistantMessageId": message, "approved": true, "language": "en" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{decided}");
    assert_eq!(decided["assistantMessageId"], json!(message));
    let mut created_by = None;
    for _ in 0..400 {
        created_by = sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "createdByUserId" FROM "Monitor" WHERE "projectId" = $1 AND "name" = 'status.example.com'"#,
        )
        .bind(f.project)
        .fetch_optional(&pool)
        .await?
        .flatten();
        if created_by.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(created_by, Some(f.sam.id));
    let view = f.settled(f.sam).await?;
    let answer = &view["messages"][1];
    assert_eq!(answer["status"], json!("Completed"), "{view}");
    assert_eq!(answer["toolActions"][0]["status"], json!("Executed"));
    assert_eq!(
        answer["contentInMarkdown"],
        json!("status.example.com is monitored now.")
    );
    Ok(())
}

/// The Kubernetes agent of the cluster is of an older chart, which put a Runner in it and no
/// Kubernetes AI agent (#18365).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_responder_asks_about_a_cluster_that_has_only_a_runner_in_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, Vec::new(), None, true).await?;
    let (prod, runner) = cluster_with_a_runner(&f.pool, f.project).await?;
    play_agents(&f.pool, &[("%", prints(PODS))]).await?;
    let pods = json!({
        "clusterId": prod, "command": "kubectl get pods -n shop", "rationale": "Which restart"
    });
    let call: &'static str = format!("{CALL}run_kubectl {pods}").leak();
    let script = [Some(call), Some("checkout restarts.")];
    f.llm.answers.lock().extend(script);
    f.ask(f.priya, "Which pods restart?").await?;
    let view = f.settled(f.priya).await?;
    assert_eq!(
        view["messages"][1]["contentInMarkdown"],
        json!("checkout restarts."),
        "{view}"
    );

    let mut asked = f.llm.seen.lock().clone();
    asked.retain(|call| call.feature == INVESTIGATION_THREAD_FEATURE);
    let offered: Vec<&str> = asked[0]
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.name.as_str())
        .collect();
    for tool in ["list_command_targets", "run_kubectl"] {
        assert!(offered.contains(&tool), "{offered:?}");
    }
    assert!(!offered.contains(&"run_infrastructure_command"));
    let told = asked[1].messages.last().map(|message| &message.content);
    assert!(told.is_some_and(|told| told.contains(PODS)), "{told:?}");
    assert_eq!(sent_to(&f.pool).await?, [(Some(runner), None)]);
    Ok(())
}

/// Alert threads load their alert's number, severity, state, monitor, and labels via PostgreSQL,
/// and enforce plan & unpaid-subscription gates when billing is enabled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alert_thread_loads_alert_details_and_enforces_billing_gates() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    let project = seed_project(&pool, "AlertsShop", "Alerts go to on-call.").await?;
    let priya_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, email, slug, name) VALUES ($1, 1, $2, $2, 'Priya')"#,
    )
    .bind(priya_id)
    .bind(format!("alert-thread-{priya_id}@example.test"))
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(
        ["alert", "thread", "jwt"].join("-"),
    ));
    resolver.set_user_tenant_permissions(
        priya_id.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );

    let alert_state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState")
           VALUES (1, $1, 'Triggered', '#ef4444', 1, TRUE) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let alert_severity = one(
        &pool,
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', $2, '#ef4444', 1) RETURNING "_id""#,
        project,
        "critical",
    )
    .await?;
    let monitor_status = one(
        &pool,
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Operational', $2, '#22c55e', TRUE, 1) RETURNING "_id""#,
        project,
        "operational",
    )
    .await?;
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Checkout API', 'checkout-api', 'API', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(monitor_status)
    .fetch_one(&pool)
    .await?;
    let label = one(
        &pool,
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color)
           VALUES (1, $1, 'payments', $2, '#000000') RETURNING "_id""#,
        project,
        "payments",
    )
    .await?;
    let alert: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert"
               (version, "projectId", title, description, "currentAlertStateId", "alertSeverityId",
                "monitorId", "alertNumber", "alertNumberWithPrefix")
           VALUES (1, $1, 'High error rate', '5xx over 5%', $2, $3, $4, 7, 'ALT-7')
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(alert_state)
    .bind(alert_severity)
    .bind(monitor)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "AlertLabel" ("alertId", "labelId") VALUES ($1, $2)"#)
        .bind(alert)
        .bind(label)
        .execute(&pool)
        .await?;

    let llm = Arc::new(ScriptedProjectLlm {
        seen: Mutex::default(),
        answers: Mutex::new(vec![Some("Checkout API alert ALT-7 looks elevated.")].into()),
        gate: None,
    });
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let providers = Arc::new(InMemoryAiStore::new());
    providers.put_provider(LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id: None,
        name: Some("Global provider".to_string()),
        llm_type: Some("OpenAI".to_string()),
        api_key: Some("sk-global".to_string()),
        model_name: Some("gpt-5.1".to_string()),
        is_global_llm: true,
        ..LlmProviderRecord::default()
    });
    let billing_store = Arc::new(InMemoryAiStore::new());
    let live_billing = AiBilling::new(
        Arc::clone(&billing_store) as Arc<dyn ou_ai::store::ProjectAiStore>,
        RechargeGuard::without_valkey(),
        true,
        None,
    );
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let state = AiState::with_pipeline_store(
        LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: None,
            base_url: None,
            model_name: None,
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger))),
        Arc::new(Unasked),
        Arc::new(PgAiPipelinesStore::with_service(pool.clone(), service))
            as Arc<dyn AiPipelineStore>,
    )
    .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
    .with_project_llm(Arc::clone(&llm) as Arc<dyn ProjectLlm>)
    .with_llm_provider_store(providers as Arc<dyn LlmProviderStore>)
    .with_live_billing(
        live_billing,
        Arc::clone(&billing_store) as Arc<dyn ou_ai::store::ProjectAiStore>,
    );
    let f = Fixture {
        pool,
        app: build_app_pipelines_router(Arc::new(state)),
        resolver,
        llm,
        project,
        priya: Person {
            id: priya_id,
            project,
        },
        sam: Person {
            id: priya_id,
            project,
        },
        outsider: Person {
            id: priya_id,
            project,
        },
        incident: alert,
    };

    // 1. Free plan refused when billing is enabled.
    f.resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (status, reply) = f
        .post(
            f.priya,
            SEND,
            json!({ "subjectType": "alert", "subjectId": alert.to_string(), "content": "Why?" }),
        )
        .await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{reply}");
    assert_eq!(
        reply["message"],
        json!("Please upgrade your plan to Growth to talk to OneUptime AI.")
    );

    // 2. Unpaid Growth subscription refused when billing is enabled.
    f.resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: true,
        requires_sso: false,
    });
    let (status, reply) = f
        .post(
            f.priya,
            SEND,
            json!({ "subjectType": "alert", "subjectId": alert.to_string(), "content": "Why?" }),
        )
        .await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{reply}");
    assert_eq!(
        reply["message"],
        json!("Your current subscription is in an unpaid state. Looks like your payment method failed. Please add a new payment method in Project Settings > Billing and Invoices > Invoices to pay unpaid invoices.")
    );

    // 3. Paid Growth plan loads Alert details (number, severity, state, monitor, label) from PG.
    f.resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (status, sent) = f
        .post(
            f.priya,
            SEND,
            json!({
                "subjectType": "alert",
                "subjectId": alert.to_string(),
                "content": "What triggered this alert?",
                "permissionMode": "ReadOnly",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");

    let mut view = Value::Null;
    for _ in 0..400 {
        let (st, seen) = f
            .post(
                f.priya,
                VIEW,
                json!({ "subjectType": "alert", "subjectId": alert.to_string() }),
            )
            .await?;
        assert_eq!(st, StatusCode::OK, "{seen}");
        view = seen;
        if view["isBusy"] == json!(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        view["messages"][1]["contentInMarkdown"],
        json!("Checkout API alert ALT-7 looks elevated."),
        "{view}"
    );
    let system_prompt = f
        .llm
        .seen
        .lock()
        .iter()
        .find(|call| call.feature == INVESTIGATION_THREAD_FEATURE)
        .and_then(|call| call.messages.first())
        .map(|msg| msg.content.clone())
        .unwrap_or_default();
    for expected in [
        "Alert ALT-7",
        "High error rate",
        "Critical",
        "Triggered",
        "Checkout API",
        "payments",
    ] {
        assert!(
            system_prompt.contains(expected),
            "missing {expected} in {system_prompt}"
        );
    }
    Ok(())
}
