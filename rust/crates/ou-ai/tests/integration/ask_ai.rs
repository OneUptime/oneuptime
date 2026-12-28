//! Ask AI, as the Dashboard uses it (#14462), on PostgreSQL: each button's request with the
//! body the Dashboard sends, the keys it reads back, Node's refusals, and the rows the
//! Dashboard then reads through the CRUD API - every model call through the project's AI
//! service (`ProjectLlm`) with the provider asked for, never the server's static provider.

mod addresses_shown;
mod cloud_pages;
mod code_changes;
mod commands;
mod docs_questions;
mod mcp_changes;
mod pull_requests;
mod shown_under_an_answer;
mod tools_sent;
mod workflow_changes;

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_ai::ask_ai::{CHAT_TITLE_FEATURE, OBSERVABILITY_CHAT_FEATURE, STOPPED_BY_USER_TEXT};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::external_mcp::check::ExternalMcpSettings;
use ou_ai::external_mcp::store::PgExternalMcpServerStore;
use ou_ai::external_mcp::toolkit::{CALL_MCP_TOOL, LIST_MCP_TOOLS};
use ou_ai::incidents_tool_reads::{
    install_incidents_tool_reader, IncidentsToolRead, IncidentsToolReader,
};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::memory::InMemoryAiStore;
use ou_ai::store::{AiPipelineStore, LlmLogRecord, LlmLogStatus, PgAiPipelinesStore};
use ou_ai::*;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_http_kit::ssrf::AllowlistEntry;
use ou_testkit::tool_schemas::lists_without_items;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

/// The tool the scripted model reads the project's records with.
const TOOL: &str = "query_incidents";
/// What the tool answers.
const TOOL_ROWS: &str = r#"[{"title":"Checkout API down","state":"Investigating"}]"#;
/// The scripted model's answer, citing the tool's result.
const ANSWER: &str = "One incident is open: Checkout API down [C1].";
/// The title the scripted model gives a conversation.
const TITLE: &str = "Open checkout incidents";

/// One scripted reply of the chat's model.
#[derive(Debug, Clone)]
enum Reply {
    /// Calls the tool.
    Tool,
    /// Asks what the project's MCP servers offer.
    ListMcpTools,
    /// Answers.
    Answer(&'static str),
    /// Fails, in these words.
    Fail(&'static str),
    /// Calls a tool with these arguments (JSON).
    Call(&'static str, &'static str),
    /// Calls these tools, each with its arguments (JSON), in one answer: one plan.
    Calls(Vec<(&'static str, &'static str)>),
    /// Calls a tool with the arguments it makes of the conversation so far.
    Made(&'static str, fn(&AiLogRequest) -> Value),
}

/// The project's AI service, as the turn reaches it: records every call and answers from a
/// script; with a gate, each chat call waits for a permit first.
#[derive(Debug)]
struct ScriptedProjectLlm {
    seen: Mutex<Vec<AiLogRequest>>,
    script: Mutex<VecDeque<Reply>>,
    gate: Option<Arc<tokio::sync::Semaphore>>,
    answered: AtomicUsize,
}

impl ScriptedProjectLlm {
    fn new(script: Vec<Reply>) -> Self {
        Self {
            seen: Mutex::new(Vec::new()),
            script: Mutex::new(script.into()),
            gate: None,
            answered: AtomicUsize::new(0),
        }
    }

    fn gated(script: Vec<Reply>, gate: Arc<tokio::sync::Semaphore>) -> Self {
        Self {
            gate: Some(gate),
            ..Self::new(script)
        }
    }

    fn calls_of(&self, feature: &str) -> Vec<AiLogRequest> {
        self.seen
            .lock()
            .iter()
            .filter(|request| request.feature == feature)
            .cloned()
            .collect()
    }
}

fn logged(
    request: &AiLogRequest,
    content: &str,
    tool_calls: Option<Vec<LLMToolCall>>,
) -> AiLogResponse {
    let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
    log.total_tokens = 120;
    log.completion_tokens = 20;
    log.cost_in_usd_cents = 3;
    log.model_name = Some("project-model".to_string());
    log.llm_provider_name = Some("Project provider".to_string());
    let stop_reason = if tool_calls.is_some() {
        StopReason::ToolUse
    } else {
        StopReason::Stop
    };
    AiLogResponse {
        content: content.to_string(),
        tool_calls,
        stop_reason: Some(stop_reason),
        reasoning: None,
        llm_log_id: Uuid::new_v4(),
        llm_log: log,
    }
}

#[async_trait]
impl ProjectLlm for ScriptedProjectLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.seen.lock().push(request.clone());
        if request.feature == CHAT_TITLE_FEATURE {
            return Ok(logged(&request, TITLE, None));
        }
        if let Some(gate) = &self.gate {
            let permit = gate
                .acquire()
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
            permit.forget();
        }
        let reply = {
            let mut script = self.script.lock();
            // Offered no tools, it goes on to what it answers.
            while request.tools.is_none() && matches!(script.front(), Some(Reply::Tool)) {
                script.pop_front();
            }
            script
                .pop_front()
                .unwrap_or(Reply::Answer("Nothing more to add."))
        };
        self.answered.fetch_add(1, Ordering::SeqCst);
        let calling = |tool: &str| {
            logged(
                &request,
                "",
                Some(vec![LLMToolCall {
                    id: "call-1".to_string(),
                    name: tool.to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                }]),
            )
        };
        match reply {
            Reply::Tool => Ok(calling(TOOL)),
            Reply::ListMcpTools => Ok(calling(LIST_MCP_TOOLS)),
            Reply::Answer(text) => Ok(logged(&request, text, None)),
            Reply::Fail(words) => Err(DbError::BadData(words.to_string())),
            Reply::Call(tool, arguments) => Ok(logged(
                &request,
                "",
                Some(vec![scripted_call(&request, tool, arguments)]),
            )),
            Reply::Made(tool, arguments) => {
                let arguments = arguments(&request).to_string();
                Ok(logged(
                    &request,
                    "",
                    Some(vec![scripted_call(&request, tool, &arguments)]),
                ))
            }
            Reply::Calls(calls) => Ok(logged(
                &request,
                "",
                Some(
                    calls
                        .into_iter()
                        .map(|(tool, arguments)| scripted_call(&request, tool, arguments))
                        .collect(),
                ),
            )),
        }
    }
}

/// A call of `tool` the scripted model makes in answer to `request`, with these arguments
/// (JSON). Its id is one no earlier call of the turn has: `call-<tool>`, then `call-<tool>-2`.
fn scripted_call(request: &AiLogRequest, tool: &str, arguments: &str) -> LLMToolCall {
    let earlier = request
        .messages
        .iter()
        .flat_map(|message| message.tool_calls.iter().flatten())
        .filter(|call| call.name == tool)
        .count();
    LLMToolCall {
        id: match earlier {
            0 => format!("call-{tool}"),
            _ => format!("call-{tool}-{}", earlier + 1),
        },
        name: tool.to_string(),
        arguments: serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default(),
        arguments_parse_error: None,
    }
}

/// The tools, recording each call.
#[derive(Debug, Default)]
struct RecordingTools {
    seen: Mutex<Vec<(String, String)>>,
    /// What a read finds, in place of [`TOOL_ROWS`].
    rows: Mutex<Option<String>>,
}

#[async_trait]
impl ObservabilityToolExecutor for RecordingTools {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        _arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        self.seen
            .lock()
            .push((project_id.to_string(), tool_name.to_string()));
        Ok(ToolExecutionOutcome {
            success: true,
            text: self
                .rows
                .lock()
                .clone()
                .unwrap_or_else(|| TOOL_ROWS.to_string()),
            row_count: Some(1),
            error_message: None,
            details: None,
        })
    }
}

/// The server's static provider: never to be asked.
#[derive(Debug, Default)]
struct StaticProvider {
    calls: AtomicUsize,
}

#[async_trait]
impl LlmCompletionBackend for StaticProvider {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(LlmError::Unanswered(
            "the static provider must not be asked".to_string(),
        ))
    }
}

fn static_provider_config() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-static".to_string()),
        base_url: None,
        model_name: Some("static-model".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

struct Fixture {
    pool: PgPool,
    app: Router,
    /// The server's AI state, which the approval inbox resumes answers through.
    state: Arc<AiState>,
    /// The app's service.
    service: Arc<PgService>,
    resolver: Arc<InMemoryAuthResolver>,
    llm: Arc<ScriptedProjectLlm>,
    tools: Arc<RecordingTools>,
    static_provider: Arc<StaticProvider>,
    project: Uuid,
    other_project: Uuid,
    asker: Uuid,
    colleague: Uuid,
}

async fn seed_project(pool: &PgPool, enable_ai: bool) -> Result<Uuid, Failure> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'Ask AI', $2, $3, 10000)"#,
    )
    .bind(id)
    .bind(format!("ask-ai-{id}"))
    .bind(enable_ai)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_user(pool: &PgPool) -> Result<Uuid, Failure> {
    let id = Uuid::new_v4();
    let email = format!("ask-ai-{id}@example.test");
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#)
        .bind(id)
        .bind(&email)
        .execute(pool)
        .await?;
    Ok(id)
}

async fn seed_provider(
    pool: &PgPool,
    project: Option<Uuid>,
    is_global: bool,
) -> Result<Uuid, Failure> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "name", "slug", "llmType", "modelName", "projectId", "isGlobalLlm")
           VALUES ($1, 1, 'Provider', $2, 'OpenAI', 'gpt-5.1', $3, $4)"#,
    )
    .bind(id)
    .bind(format!("llm-{id}"))
    .bind(project)
    .bind(is_global)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The server with Ask AI's routes, a scripted model, and the people of two projects.
async fn fixture(
    pool: PgPool,
    llm: ScriptedProjectLlm,
    server_products: Option<&str>,
) -> Result<Fixture, Failure> {
    fixture_with(pool, llm, server_products, false).await
}

/// The same, its records made through a service with the models' own hooks, as a server's:
/// what Ask AI's actions make is what the app makes.
async fn fixture_with(
    pool: PgPool,
    llm: ScriptedProjectLlm,
    server_products: Option<&str>,
    hooked: bool,
) -> Result<Fixture, Failure> {
    fixture_of(pool, llm, server_products, hooked, None).await
}

/// The same, the tools the server's own: the project's records on PostgreSQL and its telemetry
/// on `telemetry`, as a server reads them.
async fn fixture_reading(
    pool: PgPool,
    llm: ScriptedProjectLlm,
    telemetry: Arc<dyn ClickHouseQueryClient>,
) -> Result<Fixture, Failure> {
    fixture_of(pool, llm, None, false, Some(telemetry)).await
}

async fn fixture_of(
    pool: PgPool,
    llm: ScriptedProjectLlm,
    server_products: Option<&str>,
    hooked: bool,
    telemetry: Option<Arc<dyn ClickHouseQueryClient>>,
) -> Result<Fixture, Failure> {
    let project = seed_project(&pool, true).await?;
    let other_project = seed_project(&pool, true).await?;
    let asker = seed_user(&pool).await?;
    let colleague = seed_user(&pool).await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(["ask", "ai", "secret"].join("-")));
    for id in [project, other_project] {
        resolver.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let grant = |user: Uuid, project: Uuid, permission: &str| {
        resolver.set_user_tenant_permissions(
            user.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    };
    grant(asker, project, "ProjectOwner");
    grant(asker, other_project, "ProjectOwner");
    grant(colleague, project, "ProjectMember");

    let llm = Arc::new(llm);
    let tools = Arc::new(RecordingTools::default());
    let static_provider = Arc::new(StaticProvider::default());
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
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
    let pipelines = if hooked {
        PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&service))
    } else {
        PgAiPipelinesStore::new(pool.clone())
    };
    // The tests' MCP servers answer on this machine.
    let mut mcp_settings = ExternalMcpSettings::default();
    let this_machine = AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32);
    mcp_settings.egress.allowlist.push(this_machine);
    let mut state = AiState::with_pipeline_store(
        static_provider_config(),
        billing,
        Arc::clone(&static_provider) as Arc<dyn LlmCompletionBackend>,
        Arc::new(pipelines) as Arc<dyn AiPipelineStore>,
    )
    .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
    .with_project_llm(Arc::clone(&llm) as Arc<dyn ProjectLlm>)
    .with_external_mcp_servers(
        Arc::new(PgExternalMcpServerStore::new(
            pool.clone(),
            Arc::clone(&service),
            "ask-ai-test-secret",
            None,
        )),
        mcp_settings,
    )
    .with_dashboard_url("https://oneuptime.example/dashboard");
    state = match telemetry {
        // The server's own tools, on PostgreSQL and this telemetry.
        Some(telemetry) => state.with_clickhouse_client(telemetry),
        None => state
            .with_observability_executor(Arc::clone(&tools) as Arc<dyn ObservabilityToolExecutor>),
    };
    if let Some(starting_value) = server_products {
        state = state.with_server_products(ServerProducts::new(
            Arc::clone(&service),
            starting_value,
            false,
        ));
    }
    let state = Arc::new(state);
    Ok(Fixture {
        pool,
        app: build_app_pipelines_router(Arc::clone(&state)),
        state,
        service,
        resolver,
        llm,
        tools,
        static_provider,
        project,
        other_project,
        asker,
        colleague,
    })
}

impl Fixture {
    fn session(&self, user: Uuid) -> Result<String, Failure> {
        Ok(self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?)
    }

    /// A button's request, as the Dashboard sends it: the person's session, the project they
    /// are in, and the body.
    async fn post_as(
        &self,
        user: Uuid,
        project: Uuid,
        route: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Failure> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/ai-chat/{route}"))
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", self.session(user)?),
            )
            .header("tenantid", project.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, value))
    }

    async fn post(&self, route: &str, body: Value) -> Result<(StatusCode, Value), Failure> {
        self.post_as(self.asker, self.project, route, body).await
    }

    /// A question, and the ids the Dashboard reads back.
    async fn ask(&self, body: Value) -> Result<Asked, Failure> {
        let (status, reply) = self.post("send-message", body).await?;
        if status != StatusCode::OK {
            return Err(format!("send-message answered {status}: {reply}").into());
        }
        let id = |key: &str| -> Result<Uuid, Failure> {
            let text = reply[key].as_str().ok_or(format!("no {key} in {reply}"))?;
            Ok(Uuid::parse_str(text)?)
        };
        Ok(Asked {
            conversation: id("conversationId")?,
            user_message: id("userMessageId")?,
            assistant_message: id("assistantMessageId")?,
            run: id("aiRunId")?,
        })
    }

    /// The run's status once it is no longer Running.
    async fn finished(&self, run: Uuid) -> Result<String, Failure> {
        for _ in 0..400 {
            let status: String =
                sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
                    .bind(run)
                    .fetch_one(&self.pool)
                    .await?;
            if status != "Running" {
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(format!("the run {run} is still Running").into())
    }

    /// The run's status once it is `expected`, or another that ends it.
    async fn settled_as(&self, run: Uuid, expected: &str) -> Result<String, Failure> {
        for _ in 0..400 {
            let status: String =
                sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
                    .bind(run)
                    .fetch_one(&self.pool)
                    .await?;
            if status == expected || matches!(status.as_str(), "Completed" | "Error" | "Cancelled")
            {
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(format!("the run {run} is not {expected}").into())
    }

    /// An answer's status and its actions, as the Dashboard reads them.
    async fn answer_of(&self, message: Uuid) -> Result<(String, Value, Value), Failure> {
        let row = sqlx::query(
            r#"SELECT "status", "toolActions", "citations" FROM "AIConversationMessage" WHERE "_id" = $1"#,
        )
        .bind(message)
        .fetch_one(&self.pool)
        .await?;
        Ok((
            row.try_get("status")?,
            row.try_get::<Option<Value>, _>("toolActions")?
                .unwrap_or(Value::Null),
            row.try_get::<Option<Value>, _>("citations")?
                .unwrap_or(Value::Null),
        ))
    }

    /// The project's statuses and severities a new monitor's criteria name, as a project's
    /// first ones are: the operational and offline statuses, and a live severity of each kind;
    /// and its people on its team, as members of a project are.
    async fn seed_monitor_statuses(&self) -> Result<(Uuid, Uuid, Uuid), Failure> {
        let id = |prefix: &str| format!("{prefix}-{}", Uuid::new_v4().simple());
        let team: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, 'Team', $2) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(id("team"))
        .fetch_one(&self.pool)
        .await?;
        for user in [self.asker, self.colleague] {
            sqlx::query(
                r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, $1, $2, $3, TRUE)"#,
            )
            .bind(self.project)
            .bind(team)
            .bind(user)
            .execute(&self.pool)
            .await?;
        }
        let operational: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", "isOfflineState", priority)
               VALUES (1, $1, 'Operational', $2, '#22c55e', TRUE, FALSE, 1) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(id("operational"))
        .fetch_one(&self.pool)
        .await?;
        let offline: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", "isOfflineState", priority)
               VALUES (1, $1, 'Offline', $2, '#ef4444', FALSE, TRUE, 2) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(id("offline"))
        .fetch_one(&self.pool)
        .await?;
        let severity: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Critical', $2, '#ef4444', 1) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(id("critical"))
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'High', $2, '#f97316', 1)"#,
        )
        .bind(self.project)
        .bind(id("high"))
        .execute(&self.pool)
        .await?;
        Ok((operational, offline, severity))
    }

    /// The cards an answer's actions left, as the Dashboard draws them.
    async fn widgets_of(&self, message: Uuid) -> Result<Value, Failure> {
        let widgets: Option<Value> =
            sqlx::query_scalar(r#"SELECT "widgets" FROM "AIConversationMessage" WHERE "_id" = $1"#)
                .bind(message)
                .fetch_one(&self.pool)
                .await?;
        Ok(widgets.unwrap_or(Value::Null))
    }

    /// The project's monitors, by name.
    async fn monitors(&self) -> Result<Vec<String>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "name" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "name""#,
        )
        .bind(self.project)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The conversation's title, once it is `expected` (it is written after the run ends).
    async fn titled(&self, conversation: Uuid, expected: &str) -> Result<(), Failure> {
        let mut title = None;
        for _ in 0..200 {
            title = self
                .text(
                    r#"SELECT "title" FROM "AIConversation" WHERE "_id" = $1"#,
                    conversation,
                )
                .await?;
            if title.as_deref() == Some(expected) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(format!("the conversation is titled {title:?}, not {expected:?}").into())
    }

    async fn text(&self, sql: &'static str, id: Uuid) -> Result<Option<String>, Failure> {
        Ok(sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(&self.pool)
            .await?)
    }

    async fn event_types(&self, run: Uuid) -> Result<Vec<(i32, String)>, Failure> {
        let rows = sqlx::query(
            r#"SELECT "sequence", "eventType" FROM "AIRunEvent" WHERE "aiRunId" = $1 ORDER BY "sequence""#,
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| Ok((row.try_get("sequence")?, row.try_get("eventType")?)))
            .collect()
    }

    /// The run's events once one of them is `kind`. A turn writes the run's status before the
    /// event that says so (`RunCompleted`, `RunFailed`, `ApprovalRequested`), as Node's did, so
    /// a read just after the status can come before the event.
    async fn events_once(&self, run: Uuid, kind: &str) -> Result<Vec<(i32, String)>, Failure> {
        for _ in 0..400 {
            let events = self.event_types(run).await?;
            if events.iter().any(|(_, each)| each == kind) {
                return Ok(events);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let events = self.event_types(run).await?;
        Err(format!("the run {run} has no {kind} event: {events:?}").into())
    }
}

/// What `send-message` answers.
#[derive(Debug, Clone, Copy)]
struct Asked {
    conversation: Uuid,
    user_message: Uuid,
    assistant_message: Uuid,
    run: Uuid,
}

fn error_of(reply: &Value) -> Option<&str> {
    reply.get("error").and_then(Value::as_str)
}

fn the_question(content: &str) -> Value {
    json!({ "content": content, "permissionMode": "AskForApproval", "language": "en" })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_is_answered_from_the_projects_data_on_the_provider_asked_for() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![Reply::Tool, Reply::Answer(ANSWER)]),
        None,
    )
    .await?;
    let provider = seed_provider(&f.pool, Some(f.project), false).await?;
    let incident = Uuid::new_v4();

    // The body the Dashboard sends.
    let asked = f
        .ask(json!({
            "content": "Which incidents are open?",
            "permissionMode": "AskForApproval",
            "language": "de",
            "timezone": "Europe/Berlin",
            "llmProviderId": provider.to_string(),
            "pageContext": {
                "type": "Incident",
                "entityId": incident.to_string(),
                "entityTitle": "Checkout API down"
            }
        }))
        .await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    f.titled(asked.conversation, TITLE).await?;

    // The answer, its run and its activity, as the Dashboard reads them.
    let answer = sqlx::query(
        r#"SELECT "role", "status", "contentInMarkdown", "citations", "aiRunId", "userId", "conversationId"
           FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(asked.assistant_message)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(answer.try_get::<String, _>("role")?, "Assistant");
    assert_eq!(answer.try_get::<String, _>("status")?, "Completed");
    assert_eq!(
        answer
            .try_get::<Option<String>, _>("contentInMarkdown")?
            .as_deref(),
        Some(ANSWER)
    );
    assert_eq!(
        answer.try_get::<Option<Uuid>, _>("aiRunId")?,
        Some(asked.run)
    );
    assert_eq!(answer.try_get::<Option<Uuid>, _>("userId")?, Some(f.asker));
    assert_eq!(
        answer.try_get::<Uuid, _>("conversationId")?,
        asked.conversation
    );
    let citations = answer
        .try_get::<Option<Value>, _>("citations")?
        .unwrap_or_default();
    assert_eq!(citations[0]["id"], json!("C1"));
    assert_eq!(citations[0]["toolName"], json!(TOOL));
    assert_eq!(citations[0]["rowCount"], json!(1));

    let question = sqlx::query(
        r#"SELECT "role", "status", "contentInMarkdown" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(asked.user_message)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(question.try_get::<String, _>("role")?, "User");
    assert_eq!(question.try_get::<String, _>("status")?, "Completed");
    assert_eq!(
        question
            .try_get::<Option<String>, _>("contentInMarkdown")?
            .as_deref(),
        Some("Which incidents are open?")
    );

    let run = sqlx::query(
        r#"SELECT "runType", "userId", "conversationId", "llmCallCount", "toolCallCount",
                  "totalTokens", "totalCostInUSDCents", "completedAt", "errorMessage", "egressManifest"
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(asked.run)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(run.try_get::<String, _>("runType")?, "Chat");
    assert_eq!(run.try_get::<Option<Uuid>, _>("userId")?, Some(f.asker));
    assert_eq!(
        run.try_get::<Option<Uuid>, _>("conversationId")?,
        Some(asked.conversation)
    );
    assert_eq!(run.try_get::<Option<i32>, _>("llmCallCount")?, Some(2));
    assert_eq!(run.try_get::<Option<i32>, _>("toolCallCount")?, Some(1));
    assert!(run.try_get::<Option<i32>, _>("totalTokens")?.unwrap_or(0) > 0);
    assert_eq!(
        run.try_get::<Option<i32>, _>("totalCostInUSDCents")?,
        Some(6)
    );
    assert!(run
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("completedAt")?
        .is_some());
    assert_eq!(run.try_get::<Option<String>, _>("errorMessage")?, None);
    let manifest = run
        .try_get::<Option<Value>, _>("egressManifest")?
        .unwrap_or_default();
    assert_eq!(manifest["llmCallCount"], json!(2));
    assert_eq!(manifest["toolDataSentToLlm"][0]["toolName"], json!(TOOL));

    let conversation = sqlx::query(
        r#"SELECT "permissionMode", "llmProviderId", "pageContext", "createdByUserId", "lastMessageAt",
                  "createdByActorType", "lastModifiedByActorType"
           FROM "AIConversation" WHERE "_id" = $1 AND "projectId" = $2"#,
    )
    .bind(asked.conversation)
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(
        conversation
            .try_get::<Option<String>, _>("permissionMode")?
            .as_deref(),
        Some("AskForApproval")
    );
    assert_eq!(
        conversation.try_get::<Option<Uuid>, _>("llmProviderId")?,
        Some(provider)
    );
    let page = conversation
        .try_get::<Option<Value>, _>("pageContext")?
        .unwrap_or_default();
    assert_eq!(page["entityTitle"], json!("Checkout API down"));
    assert_eq!(
        conversation.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(f.asker)
    );
    // Theirs, and what the server wrote on it since - the answer's time, a title - no one's change.
    let kind = |column| conversation.try_get::<Option<String>, _>(column);
    assert_eq!(kind("createdByActorType")?.as_deref(), Some("User"));
    assert_eq!(kind("lastModifiedByActorType")?, None);

    assert_eq!(
        f.events_once(asked.run, "RunCompleted").await?,
        [
            "RunStarted",
            "LlmCallStarted",
            "LlmCallCompleted",
            "ToolCallStarted",
            "ToolCallCompleted",
            "LlmCallStarted",
            "LlmCallCompleted",
            "RunCompleted",
        ]
        .iter()
        .enumerate()
        .map(|(sequence, kind)| (i32::try_from(sequence).unwrap_or(-1), kind.to_string()))
        .collect::<Vec<_>>()
    );

    // Every model call through the project's AI service, with the provider asked for.
    let chat = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    assert_eq!(chat.len(), 2);
    for call in &chat {
        assert_eq!(call.project_id, f.project);
        assert_eq!(call.llm_provider_id, Some(provider));
        assert_eq!(call.user_id, Some(f.asker));
        assert_eq!(call.ai_run_id, Some(asked.run));
        assert_eq!(call.conversation_id, Some(asked.conversation.to_string()));
        assert!(!call.store_content_previews);
        assert_eq!(call.max_tokens, Some(4_096));
    }
    let offered: Vec<String> = chat[0]
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.name.clone())
        .collect();
    assert!(offered.contains(&TOOL.to_string()), "{offered:?}");
    assert!(offered.contains(&"search_docs".to_string()), "{offered:?}");
    assert!(!offered.contains(&"search_logs".to_string()), "{offered:?}");
    let system = &chat[0].messages[0].content;
    assert!(system.contains("Checkout API down"), "{system}");
    assert!(system.contains(&incident.to_string()), "{system}");
    assert!(system.contains("German"), "{system}");
    assert!(system.contains("Europe/Berlin"), "{system}");
    let last = chat[0]
        .messages
        .last()
        .map(|message| message.content.clone());
    assert_eq!(last.as_deref(), Some("Which incidents are open?"));
    // The tool's rows reach the model framed as data, under the citation the answer uses.
    let tool_message = chat[1]
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Tool)
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(tool_message.contains("citation=\"C1\""), "{tool_message}");
    assert!(tool_message.contains("Checkout API down"), "{tool_message}");
    assert_eq!(
        f.tools.seen.lock().clone(),
        [(f.project.to_string(), TOOL.to_string())]
    );

    let titles = f.llm.calls_of(CHAT_TITLE_FEATURE);
    assert_eq!(titles.len(), 1);
    assert_eq!(titles[0].llm_provider_id, Some(provider));
    assert!(titles[0].use_fast_model);
    assert_eq!(f.static_provider.calls.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn earlier_messages_and_the_page_reach_the_next_answer() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Answer("The checkout service has one open incident."),
            Reply::Answer("It started an hour ago."),
        ]),
        None,
    )
    .await?;
    let first = f
        .ask(json!({
            "content": "What is wrong with checkout?",
            "pageContext": { "type": "IncidentsList" }
        }))
        .await?;
    assert_eq!(f.finished(first.run).await?, "Completed");
    f.titled(first.conversation, TITLE).await?;

    // The next question carries no page: the conversation's is kept.
    let second = f
        .ask(json!({
            "content": "When did it start?",
            "conversationId": first.conversation.to_string()
        }))
        .await?;
    assert_eq!(second.conversation, first.conversation);
    assert_eq!(f.finished(second.run).await?, "Completed");

    let chat = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let replayed: Vec<(MessageRole, String)> = chat
        .last()
        .map(|call| {
            call.messages
                .iter()
                .map(|message| (message.role, message.content.clone()))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(replayed.len(), 4, "{replayed:?}");
    assert_eq!(replayed[0].0, MessageRole::System);
    assert!(
        replayed[0].1.contains("browsing the incidents list"),
        "{}",
        replayed[0].1
    );
    assert_eq!(
        replayed[1],
        (
            MessageRole::User,
            "What is wrong with checkout?".to_string()
        )
    );
    assert_eq!(replayed[2].0, MessageRole::Assistant);
    assert!(replayed[2]
        .1
        .contains("The checkout service has one open incident."));
    assert_eq!(
        replayed[3],
        (MessageRole::User, "When did it start?".to_string())
    );
    // A conversation is titled once, after its first exchange.
    assert_eq!(f.llm.calls_of(CHAT_TITLE_FEATURE).len(), 1);
    // No provider asked for: the project's own (AiService picks it).
    assert!(chat.iter().all(|call| call.llm_provider_id.is_none()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_reads_the_projects_own_mcp_servers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![Reply::ListMcpTools, Reply::Answer("It is down.")]),
        None,
    )
    .await?;
    // An address nothing answers at: the answer says so instead of guessing.
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url, "authType", "isEnabled")
           VALUES (1, $1, 'kagent', 'http://127.0.0.1:9/mcp', 'None', TRUE)"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let asked = f.ask(json!({ "content": "Which pods run?" })).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");

    let chat = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let first = chat.first().ok_or("the model was asked")?;
    assert!(
        first.messages[0]
            .content
            .contains("# External MCP servers\n")
            && first.messages[0].content.contains("\n- kagent\n"),
        "{}",
        first.messages[0].content
    );
    let offered: Vec<&str> = first
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(
        offered.contains(&LIST_MCP_TOOLS) && offered.contains(&CALL_MCP_TOOL),
        "{offered:?}"
    );
    let read = chat
        .last()
        .and_then(|call| call.messages.last())
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(read.contains("## kagent\nCould not be reached: "), "{read}");
    // The project's own records were not asked for it.
    assert!(f.tools.seen.lock().is_empty());
    Ok(())
}

/// `#17310`: OpenAI and Azure OpenAI refuse a whole question ("array schema missing items") for one
/// list, in whichever tool it is offered, that does not say what is in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_question_offers_a_tool_that_openai_refuses() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(pool, ScriptedProjectLlm::new(Vec::new()), None, true).await?;
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url, "authType", "isEnabled")
           VALUES (1, $1, 'kagent', 'http://127.0.0.1:9/mcp', 'None', TRUE)"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    // Every tool of each mode, then some of them with the one that names the others.
    let every_tool = "Give me a complete overview of the project";
    for (mode, content) in [
        ("AskForApproval", every_tool),
        ("AutoRun", every_tool),
        ("ReadOnly", every_tool),
        ("AskForApproval", "Which incidents are open?"),
    ] {
        let question = json!({ "content": content, "permissionMode": mode });
        let asked = f.ask(question).await?;
        assert_eq!(f.finished(asked.run).await?, "Completed", "{mode}");
    }
    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    assert_eq!(calls.len(), 4);
    for tool in calls.iter().flat_map(|call| call.tools.iter().flatten()) {
        let refused = lists_without_items(&tool.input_schema);
        assert!(refused.is_empty(), "{}: {refused:?}", tool.name);
    }
    let offered = offered_to_model(&f.llm);
    for name in ["update_workflow", "commit_code_to_branch", CALL_MCP_TOOL] {
        assert!(
            offered.iter().any(|tool| tool == name),
            "{name} was not offered"
        );
    }
    Ok(())
}

/// Whoever reads that an answer is finished can ask the next question at once, however long the
/// server takes to close its run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_answer_makes_way_for_the_next_question() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::raw_sql(
        r#"CREATE FUNCTION close_slowly() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN PERFORM pg_sleep(2); RETURN NEW; END $$;
           CREATE TRIGGER close_slowly BEFORE UPDATE ON "AIRun" FOR EACH ROW
           WHEN (OLD."status" = 'Running' AND NEW."status" = 'Completed')
           EXECUTE FUNCTION close_slowly()"#,
    )
    .execute(&pool)
    .await?;
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![Reply::Answer(ANSWER), Reply::Answer(ANSWER)]),
        None,
    )
    .await?;
    let asked = f.ask(the_question("Which incidents are open?")).await?;
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let status = f
                .text(
                    r#"SELECT "status" FROM "AIConversationMessage" WHERE "_id" = $1"#,
                    asked.assistant_message,
                )
                .await?;
            if status.as_deref() == Some("Completed") {
                return Ok::<(), Failure>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;

    let (status, reply) = f
        .post(
            "send-message",
            json!({ "content": "And yesterday's?", "conversationId": asked.conversation.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    Ok(())
}

/// `#16996`: a model that asks for the same rows again and again is told so, then has to answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_that_goes_in_circles_ends_within_seven_model_calls() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut script = vec![Reply::Tool; 20];
    script.push(Reply::Answer(ANSWER));
    let f = fixture(pool, ScriptedProjectLlm::new(script), None).await?;
    let asked = f.ask(the_question("Which incidents are open?")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");

    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    assert_eq!(calls.len(), 7);
    let told = |call: usize| {
        calls[call]
            .messages
            .last()
            .map(|last| last.content.as_str())
    };
    assert_eq!(
        told(4),
        Some("Your last 3 rounds of tool calls returned only results you had already seen. Do not repeat them: try a different approach, or answer with what you have.")
    );
    assert!(calls[5].tools.is_some() && calls[6].tools.is_none());
    assert!(
        told(6).is_some_and(|last| last.contains("this run is going in circles. Answer now")),
        "{:?}",
        told(6)
    );
    let written: Option<String> = sqlx::query_scalar(
        r#"SELECT "contentInMarkdown" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(asked.assistant_message)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(
        written,
        Some(format!(
            "{ANSWER}\n\n_This run stopped early: it kept repeating calls that showed it nothing new._"
        ))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_cancels_the_answer_being_written() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let f = fixture(
        pool,
        ScriptedProjectLlm::gated(vec![Reply::Answer("Too late.")], Arc::clone(&gate)),
        None,
    )
    .await?;
    let asked = f.ask(the_question("Summarize today's alerts.")).await?;
    for _ in 0..200 {
        if !f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // A second question waits for the first answer.
    let (status, reply) = f
        .post(
            "send-message",
            json!({ "content": "And yesterday's?", "conversationId": asked.conversation.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        error_of(&reply),
        Some("A response is already being generated (or is waiting for your approval) in this conversation.")
    );

    // Stop.
    let (status, reply) = f
        .post(
            "cancel-run",
            json!({ "conversationId": asked.conversation.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply,
        json!({
            "conversationId": asked.conversation.to_string(),
            "aiRunId": asked.run.to_string(),
            "cancelled": true
        })
    );
    let read_back = || async {
        let run = sqlx::query(
            r#"SELECT "status", "errorMessage", "completedAt" FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(asked.run)
        .fetch_one(&f.pool)
        .await?;
        let message = sqlx::query(
            r#"SELECT "status", "contentInMarkdown" FROM "AIConversationMessage" WHERE "_id" = $1"#,
        )
        .bind(asked.assistant_message)
        .fetch_one(&f.pool)
        .await?;
        Ok::<_, Failure>((
            run.try_get::<String, _>("status")?,
            run.try_get::<Option<String>, _>("errorMessage")?,
            run.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("completedAt")?
                .is_some(),
            message.try_get::<String, _>("status")?,
            message.try_get::<Option<String>, _>("contentInMarkdown")?,
        ))
    };
    let stopped = (
        "Cancelled".to_string(),
        Some(STOPPED_BY_USER_TEXT.to_string()),
        true,
        "Cancelled".to_string(),
        Some(STOPPED_BY_USER_TEXT.to_string()),
    );
    assert_eq!(read_back().await?, stopped);
    let last_event = sqlx::query(
        r#"SELECT "sequence", "eventType", "resultSummary" FROM "AIRunEvent"
           WHERE "aiRunId" = $1 ORDER BY "sequence" DESC LIMIT 1"#,
    )
    .bind(asked.run)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(last_event.try_get::<i32, _>("sequence")?, 100_000);
    assert_eq!(last_event.try_get::<String, _>("eventType")?, "RunFailed");
    assert_eq!(
        last_event.try_get::<Option<Value>, _>("resultSummary")?,
        Some(json!({ "errorMessage": STOPPED_BY_USER_TEXT }))
    );

    // The model answers after all: the stopped answer stays stopped.
    gate.add_permits(5);
    for _ in 0..200 {
        if f.llm.answered.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(read_back().await?, stopped);

    // Nothing is being written any more.
    let (status, reply) = f
        .post(
            "cancel-run",
            json!({ "conversationId": asked.conversation.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        error_of(&reply),
        Some("No response is being generated in this conversation.")
    );
    let (status, reply) = f.post("cancel-run", json!({})).await?;
    assert_eq!(
        (status, error_of(&reply)),
        (StatusCode::BAD_REQUEST, Some("conversationId is required."))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn feedback_is_saved_as_sent() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![Reply::Answer("Fine.")]),
        None,
    )
    .await?;
    let asked = f.ask(the_question("Is everything fine?")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let feedback = || {
        f.text(
            r#"SELECT "userFeedback" FROM "AIConversationMessage" WHERE "_id" = $1"#,
            asked.assistant_message,
        )
    };

    let message_id = asked.assistant_message.to_string();
    let (status, reply) = f
        .post(
            "message-feedback",
            json!({ "messageId": message_id, "feedback": "Down" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply,
        json!({ "messageId": message_id, "feedback": "Down" })
    );
    assert_eq!(feedback().await?.as_deref(), Some("Down"));

    let (status, reply) = f
        .post(
            "message-feedback",
            json!({ "messageId": message_id, "feedback": "Up" }),
        )
        .await?;
    assert_eq!(
        (status, reply["feedback"].clone()),
        (StatusCode::OK, json!("Up"))
    );
    assert_eq!(feedback().await?.as_deref(), Some("Up"));

    let (status, reply) = f
        .post(
            "message-feedback",
            json!({ "messageId": message_id, "feedback": null }),
        )
        .await?;
    assert_eq!(
        (status, reply["feedback"].clone()),
        (StatusCode::OK, Value::Null)
    );
    assert_eq!(feedback().await?, None);

    let refusals = [
        (json!({ "feedback": "Up" }), "messageId is required."),
        (
            json!({ "messageId": message_id }),
            "feedback is required: \"Up\", \"Down\" or null (null clears feedback).",
        ),
        (
            json!({ "messageId": message_id, "feedback": "up" }),
            "feedback must be \"Up\", \"Down\" or null (null clears feedback).",
        ),
        (
            json!({ "messageId": asked.user_message.to_string(), "feedback": "Up" }),
            "Feedback can only be left on assistant messages.",
        ),
        (
            json!({ "messageId": "not-an-id", "feedback": "Up" }),
            "Message not found.",
        ),
    ];
    for (body, refusal) in refusals {
        let (status, reply) = f.post("message-feedback", body).await?;
        assert_eq!(
            (status, error_of(&reply)),
            (StatusCode::BAD_REQUEST, Some(refusal)),
            "{reply}"
        );
    }
    assert_eq!(feedback().await?, None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_persons_conversation_is_not_found() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![Reply::Answer("Mine.")]),
        None,
    )
    .await?;
    let asked = f.ask(the_question("What changed today?")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    f.titled(asked.conversation, TITLE).await?;
    let conversation = asked.conversation.to_string();
    let message = asked.assistant_message.to_string();

    // A colleague in the same project, and the asker from another project.
    for (user, project) in [(f.colleague, f.project), (f.asker, f.other_project)] {
        let attempts = [
            (
                "send-message",
                json!({ "content": "Mine now", "conversationId": conversation }),
                "Conversation not found.",
            ),
            (
                "rename-conversation",
                json!({ "conversationId": conversation, "title": "Taken over" }),
                "Conversation not found.",
            ),
            (
                "cancel-run",
                json!({ "conversationId": conversation }),
                "Conversation not found.",
            ),
            (
                "message-feedback",
                json!({ "messageId": message, "feedback": "Down" }),
                "Message not found.",
            ),
            (
                "respond-to-approval",
                json!({ "conversationId": conversation, "assistantMessageId": message, "approved": true }),
                "Conversation not found.",
            ),
            (
                "message-test-page",
                json!({ "messageId": message, "executionLogId": Uuid::new_v4().to_string() }),
                "Message not found.",
            ),
        ];
        for (route, body, refusal) in attempts {
            let (status, reply) = f.post_as(user, project, route, body).await?;
            assert_eq!(
                (status, error_of(&reply)),
                (StatusCode::BAD_REQUEST, Some(refusal)),
                "{route}: {reply}"
            );
        }
    }
    assert_eq!(
        f.text(
            r#"SELECT "title" FROM "AIConversation" WHERE "_id" = $1"#,
            asked.conversation
        )
        .await?
        .as_deref(),
        Some(TITLE)
    );
    assert_eq!(
        f.text(
            r#"SELECT "userFeedback" FROM "AIConversationMessage" WHERE "_id" = $1"#,
            asked.assistant_message
        )
        .await?,
        None
    );
    let messages: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIConversationMessage" WHERE "conversationId" = $1"#,
    )
    .bind(asked.conversation)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(messages, 2);

    // Someone outside the project, and no one at all.
    let stranger = seed_user(&f.pool).await?;
    let (status, reply) = f
        .post_as(
            stranger,
            f.project,
            "rename-conversation",
            json!({ "conversationId": conversation, "title": "x" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/ai-chat/send-message")
        .header("tenantid", f.project.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&json!({ "content": "hi" }))?))?;
    let response = f.app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

/// OneUptime AI names a chat only while nobody has: a name its person gives it, while the first
/// answer is still being written, stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_its_person_renamed_is_not_named_by_oneuptime_ai() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let answers = vec![Reply::Answer("One is open."), Reply::Answer("An hour ago.")];
    let f = fixture(
        pool,
        ScriptedProjectLlm::gated(answers, Arc::clone(&gate)),
        None,
    )
    .await?;
    let first = f.ask(the_question("Which incidents are open?")).await?;
    let conversation = first.conversation.to_string();
    let renamed = json!({ "conversationId": conversation, "title": "Checkout outage" });
    let (status, reply) = f.post("rename-conversation", renamed).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");

    gate.add_permits(2);
    assert_eq!(f.finished(first.run).await?, "Completed");
    for _ in 0..200 {
        if !f.llm.calls_of(CHAT_TITLE_FEATURE).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(f.llm.calls_of(CHAT_TITLE_FEATURE).len(), 1);
    // The next answer is done well after the name the model gave came back.
    let second = f
        .ask(json!({ "content": "Since when?", "conversationId": conversation }))
        .await?;
    assert_eq!(f.finished(second.run).await?, "Completed");
    f.titled(first.conversation, "Checkout outage").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_changes_only_the_title() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![Reply::Answer("Done.")]),
        None,
    )
    .await?;
    let asked = f.ask(the_question("Anything new?")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    f.titled(asked.conversation, TITLE).await?;
    let conversation = asked.conversation.to_string();

    let (status, reply) = f
        .post(
            "rename-conversation",
            json!({ "conversationId": conversation, "title": "  Checkout \n  outage " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply,
        json!({ "conversationId": conversation, "title": "Checkout outage" })
    );
    assert_eq!(
        f.text(
            r#"SELECT "title" FROM "AIConversation" WHERE "_id" = $1"#,
            asked.conversation
        )
        .await?
        .as_deref(),
        Some("Checkout outage")
    );

    let refusals = [
        (json!({ "title": "x" }), "A conversation id is required."),
        (
            json!({ "conversationId": conversation, "title": "   " }),
            "A conversation title is required.",
        ),
        (
            json!({ "conversationId": conversation, "title": "x".repeat(101) }),
            "Conversation title cannot exceed 100 characters.",
        ),
        (
            json!({ "conversationId": Uuid::new_v4().to_string(), "title": "x" }),
            "Conversation not found.",
        ),
    ];
    for (body, refusal) in refusals {
        let (status, reply) = f.post("rename-conversation", body).await?;
        assert_eq!(
            (status, error_of(&reply)),
            (StatusCode::BAD_REQUEST, Some(refusal)),
            "{reply}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approvals_are_answered_as_node_answers_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![Reply::Answer("Read only.")]),
        None,
    )
    .await?;
    let asked = f.ask(the_question("Restart the checkout service.")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let conversation = asked.conversation.to_string();
    let message = asked.assistant_message.to_string();
    let decisions = json!([{ "toolCallId": "call-1", "approved": true }]);

    let (status, reply) = f
        .post("respond-to-approval", json!({ "decisions": decisions }))
        .await?;
    assert_eq!(
        (status, error_of(&reply)),
        (
            StatusCode::BAD_REQUEST,
            Some("conversationId and assistantMessageId are required.")
        )
    );
    // An answer that finished waits for nothing.
    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({ "conversationId": conversation, "assistantMessageId": message, "decisions": decisions }),
        )
        .await?;
    assert_eq!(
        (status, error_of(&reply)),
        (
            StatusCode::BAD_REQUEST,
            Some("This message is not waiting for approval.")
        )
    );

    // One that waits, but whose run kept nothing to resume from: the turn says so.
    sqlx::query(
        r#"UPDATE "AIConversationMessage" SET "status" = 'WaitingForApproval', "toolActions" = $2
           WHERE "_id" = $1"#,
    )
    .bind(asked.assistant_message)
    .bind(json!([{ "id": "call-1", "toolName": "restart_service", "status": "Pending", "requiresApproval": true }]))
    .execute(&f.pool)
    .await?;
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'WaitingForApproval' WHERE "_id" = $1"#)
        .bind(asked.run)
        .execute(&f.pool)
        .await?;
    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({ "conversationId": conversation, "assistantMessageId": message }),
        )
        .await?;
    assert_eq!(
        (status, error_of(&reply)),
        (
            StatusCode::BAD_REQUEST,
            Some("Provide either a `decisions` array or an `approved` boolean.")
        )
    );
    // Someone else's conversation is not found.
    let (status, reply) = f
        .post_as(
            f.colleague,
            f.project,
            "respond-to-approval",
            json!({ "conversationId": conversation, "assistantMessageId": message, "approved": true }),
        )
        .await?;
    assert_eq!(
        (status, error_of(&reply)),
        (StatusCode::BAD_REQUEST, Some("Conversation not found."))
    );
    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": conversation,
                "assistantMessageId": message,
                "decisions": decisions,
                "language": "en"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["aiRunId"], json!(asked.run.to_string()));
    assert_eq!(f.settled_as(asked.run, "Error").await?, "Error");
    assert_eq!(
        f.text(
            r#"SELECT "errorMessage" FROM "AIConversationMessage" WHERE "_id" = $1"#,
            asked.assistant_message
        )
        .await?
        .as_deref(),
        Some("Could not resume the turn: its saved state was missing.")
    );
    Ok(())
}

/// A question that asks Ask AI to set up monitoring for an address.
fn monitor_it(permission_mode: &str) -> Value {
    json!({
        "content": "Tell me when example.com is down.",
        "permissionMode": permission_mode,
        "language": "en"
    })
}

/// The tool definitions the turn's first model call was offered, by name.
fn offered_to_model(llm: &ScriptedProjectLlm) -> Vec<String> {
    llm.calls_of(OBSERVABILITY_CHAT_FEATURE)
        .first()
        .and_then(|call| call.tools.clone())
        .unwrap_or_default()
        .into_iter()
        .map(|tool| tool.name)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_website_monitor_is_set_up_once_its_card_is_approved() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call(
                "set_up_website_monitoring",
                r#"{"address":"example.com","monitorId":"smuggled"}"#,
            ),
            Reply::Answer("example.com is monitored now [C1]."),
        ]),
        None,
        true,
    )
    .await?;
    let (operational, _, _) = f.seed_monitor_statuses().await?;
    let asked = f.ask(monitor_it("AskForApproval")).await?;

    // The turn pauses: its card waits for the person, and nothing is made yet.
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    assert!(offered_to_model(&f.llm).contains(&"set_up_website_monitoring".to_string()));
    let (status, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(status, "WaitingForApproval");
    let action = &actions[0];
    assert_eq!(action["toolName"], "set_up_website_monitoring");
    assert_eq!(action["status"], "Pending");
    assert_eq!(action["requiresApproval"], true);
    assert_eq!(action["isMutation"], true);
    assert_eq!(action["title"], "Set up monitoring for example.com");
    assert_eq!(
        action["words"]["title"]["template"],
        "Set up monitoring for {{address}}"
    );
    // What runs is what the person approves: the schema's arguments, the interval written out.
    assert_eq!(
        action["arguments"],
        json!({ "address": "example.com", "isApi": false, "checkEveryMinutes": 5 })
    );
    let description = action["description"].as_str().unwrap_or_default();
    assert!(
        description.starts_with("A website monitor checks https://example.com every 5 minutes."),
        "{description}"
    );
    assert!(
        description.contains("OneUptime opens an incident (Critical)."),
        "{description}"
    );
    assert!(
        description.contains("You own this monitor"),
        "{description}"
    );
    let paused: Option<Value> =
        sqlx::query_scalar(r#"SELECT "pausedState" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(asked.run)
            .fetch_one(&f.pool)
            .await?;
    assert!(paused
        .is_some_and(|state| state["pendingToolCalls"][0]["name"] == "set_up_website_monitoring"));
    assert!(f.monitors().await?.is_empty());
    f.events_once(asked.run, "ApprovalRequested").await?;
    // A second question waits until the person decided.
    let (status, reply) = f
        .post(
            "send-message",
            json!({ "content": "And api.example.com?", "conversationId": asked.conversation.to_string() }),
        )
        .await?;
    assert_eq!(
        (status, error_of(&reply)),
        (
            StatusCode::BAD_REQUEST,
            Some("A response is already being generated (or is waiting for your approval) in this conversation.")
        )
    );

    // Approved: the monitor is made, as the person, by the app's service.
    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "approved": true,
                "language": "en"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply,
        json!({
            "conversationId": asked.conversation.to_string(),
            "assistantMessageId": asked.assistant_message.to_string(),
            "aiRunId": asked.run.to_string(),
        })
    );
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let monitor = sqlx::query(
        r#"SELECT "_id", "name", "monitorType", "monitoringInterval", "monitorSteps",
                  "createdByUserId", "currentMonitorStatusId"
             FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    let monitor_id: Uuid = monitor.try_get("_id")?;
    assert_eq!(monitor.try_get::<String, _>("name")?, "example.com");
    assert_eq!(monitor.try_get::<String, _>("monitorType")?, "Website");
    assert_eq!(
        monitor.try_get::<String, _>("monitoringInterval")?,
        "*/5 * * * *"
    );
    assert_eq!(
        monitor.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(f.asker)
    );
    assert_eq!(
        monitor.try_get::<Option<Uuid>, _>("currentMonitorStatusId")?,
        Some(operational)
    );
    let steps: Value = monitor.try_get("monitorSteps")?;
    let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
    assert_eq!(step["monitorDestination"]["value"], "https://example.com/");
    assert_eq!(
        step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]["incidents"]
            [0]["title"],
        "example.com is offline"
    );
    let owners: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MonitorOwnerUser" WHERE "monitorId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(f.asker)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(owners, 1, "the person owns the monitor, as the card said");

    let (status, actions, citations) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(status, "Completed");
    assert_eq!(actions[0]["status"], "Executed");
    assert_eq!(
        actions[0]["resultSummary"],
        "Set up monitor \"example.com\""
    );
    assert_eq!(citations[0]["toolName"], "set_up_website_monitoring");
    assert_eq!(
        citations[0]["target"]["params"]["monitorId"],
        json!(monitor_id.to_string())
    );
    // The card the monitor left under the answer, its test page offered once it exists.
    let widgets = f.widgets_of(asked.assistant_message).await?;
    let card = &widgets[0];
    assert_eq!(card["id"], "W1");
    assert_eq!(card["type"], "ResourceCard");
    assert_eq!(card["citationId"], citations[0]["id"]);
    assert_eq!(card["title"], "Monitor set up");
    assert_eq!(card["data"]["resourceType"], "Monitor");
    assert_eq!(card["data"]["heading"], "example.com");
    assert_eq!(card["data"]["subheading"], "Checked every 5 minutes");
    assert_eq!(
        card["data"]["fields"],
        json!([{ "label": "Address", "value": "https://example.com" }])
    );
    assert_eq!(
        card["data"]["words"]["line"],
        json!([{ "template": "Checked every {{count}} minutes", "count": 5 }])
    );
    assert_eq!(card["data"]["origin"], "Write");
    assert_eq!(card["data"]["testPage"], json!({ "kind": "self" }));
    assert_eq!(
        card["data"]["link"]["params"]["monitorId"],
        json!(monitor_id.to_string())
    );
    assert_eq!(actions[0]["widgetId"], "W1");
    assert_eq!(
        f.text(
            r#"SELECT "contentInMarkdown" FROM "AIConversationMessage" WHERE "_id" = $1"#,
            asked.assistant_message
        )
        .await?
        .as_deref(),
        Some("example.com is monitored now [C1].")
    );
    let events = f.event_types(asked.run).await?;
    let kinds: Vec<&str> = events.iter().map(|(_, kind)| kind.as_str()).collect();
    assert!(kinds.contains(&"ActionExecuted"), "{kinds:?}");
    // The activity goes on after the approval request, in order, each step once.
    let mut sequences: Vec<i32> = events.iter().map(|(sequence, _)| *sequence).collect();
    sequences.dedup();
    assert_eq!(sequences.len(), events.len(), "{events:?}");
    // The model is told what was made, after the approval.
    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let told = calls
        .last()
        .and_then(|call| call.messages.last())
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(
        told.contains("Created the Website monitor \"example.com\""),
        "{told}"
    );
    // The card offers the test page: the model is told to offer it, never that one was sent.
    assert!(
        told.contains("Under your answer the person can send themselves a test page; offer it in one sentence and never say one was sent."),
        "{told}"
    );
    Ok(())
}

/// What a person asks to have a port watched.
fn watch_port(permission_mode: &str) -> Value {
    json!({
        "content": "Monitor port 5432 on db.internal.",
        "permissionMode": permission_mode,
        "language": "en"
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_port_monitor_is_set_up_once_its_card_is_approved() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call(
                "set_up_monitor",
                r#"{"kind":"port","address":"db.internal","port":5432,"monitorId":"smuggled"}"#,
            ),
            Reply::Answer("Port 5432 on db.internal is monitored now [C1]."),
        ]),
        None,
        true,
    )
    .await?;
    let (operational, offline, _) = f.seed_monitor_statuses().await?;
    // Auto-run: a setup action still waits for the person's approval.
    let asked = f.ask(watch_port("AutoRun")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    assert!(offered_to_model(&f.llm).contains(&"set_up_monitor".to_string()));
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    let action = &actions[0];
    assert_eq!(action["toolName"], "set_up_monitor");
    assert_eq!(action["status"], "Pending");
    assert_eq!(
        action["title"],
        "Set up port monitor \"db.internal:5432 Port\""
    );
    assert_eq!(
        action["words"]["title"],
        json!({
            "template": "Set up {{kind}} monitor {{monitor}}",
            "values": { "kind": "port", "monitor": "\"db.internal:5432 Port\"" }
        })
    );
    // The schema's arguments, the name and the interval written out.
    assert_eq!(
        action["arguments"],
        json!({
            "kind": "port",
            "address": "db.internal",
            "port": 5432,
            "name": "db.internal:5432 Port",
            "checkEveryMinutes": 5
        })
    );
    assert_eq!(
        action["description"],
        "Checks TCP port 5432 on db.internal."
    );
    assert!(f.monitors().await?.is_empty());

    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "decisions": [{ "toolCallId": action["id"], "approved": true }],
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let monitor = sqlx::query(
        r#"SELECT "_id", "name", "monitorType", "monitoringInterval", "monitorSteps",
                  "createdByUserId", "currentMonitorStatusId"
             FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    let monitor_id: Uuid = monitor.try_get("_id")?;
    assert_eq!(
        monitor.try_get::<String, _>("name")?,
        "db.internal:5432 Port"
    );
    assert_eq!(monitor.try_get::<String, _>("monitorType")?, "Port");
    assert_eq!(
        monitor.try_get::<String, _>("monitoringInterval")?,
        "*/5 * * * *"
    );
    assert_eq!(
        monitor.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(f.asker)
    );
    assert_eq!(
        monitor.try_get::<Option<Uuid>, _>("currentMonitorStatusId")?,
        Some(operational)
    );
    let steps: Value = monitor.try_get("monitorSteps")?;
    let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
    assert_eq!(
        step["monitorDestination"],
        json!({ "_type": "Hostname", "value": "db.internal" })
    );
    assert_eq!(
        step["monitorDestinationPort"],
        json!({ "_type": "Port", "value": 5432 })
    );
    let offline_criteria =
        &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
    assert_eq!(offline_criteria["monitorStatusId"], offline.to_string());
    assert_eq!(
        offline_criteria["incidents"][0]["title"],
        "db.internal:5432 Port is offline"
    );
    // What the model was told, and the chip under the answer that opens the monitor.
    let (_, actions, citations) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions[0]["status"], "Executed");
    let told = f
        .llm
        .calls_of(OBSERVABILITY_CHAT_FEATURE)
        .last()
        .and_then(|call| call.messages.last())
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(
        told.contains(&format!(
            "Created port monitor \"db.internal:5432 Port\" (id: {monitor_id}), checked every 5 minute(s)."
        )),
        "{told}"
    );
    assert!(
        citations.to_string().contains(&monitor_id.to_string()),
        "{citations}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_metric_monitor_of_a_service_opens_an_incident_past_its_threshold() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call(
                "set_up_monitor",
                r#"{"kind":"metric","metricName":"http.server.request.duration","threshold":"0.5","operator":"GREATER_THAN_OR_EQUAL","service":"checkout","openIncident":true}"#,
            ),
            Reply::Answer("Checkout's latency is watched now [C1]."),
        ]),
        None,
        true,
    )
    .await?;
    let (operational, offline, _) = f.seed_monitor_statuses().await?;
    let service: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" ("version", "projectId", "name", "slug")
           VALUES (1, $1, 'Checkout', $2) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(format!("checkout-{}", Uuid::new_v4().simple()))
    .fetch_one(&f.pool)
    .await?;
    let asked = f.ask(watch_port("AskForApproval")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    let action = &actions[0];
    // The service is found without case, and named as the project names it.
    assert_eq!(
        action["title"],
        "Set up metric monitor \"Checkout (http.server.request.duration) Metric Monitor\""
    );
    assert_eq!(
        action["description"],
        "Watches metric http.server.request.duration and alerts when it crosses the threshold."
    );
    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "approved": true,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let (name, monitor_type, steps): (String, String, Value) = sqlx::query_as(
        r#"SELECT "name", "monitorType", "monitorSteps" FROM "Monitor"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(
        name,
        "Checkout (http.server.request.duration) Metric Monitor"
    );
    assert_eq!(monitor_type, "Metrics");
    let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
    assert_eq!(
        step["metricMonitor"]["telemetryServiceIds"],
        json!([{ "_type": "ObjectID", "value": service.to_string() }])
    );
    assert_eq!(
        step["metricMonitor"]["metricViewConfig"]["queryConfigs"][0]["metricQueryData"]
            ["filterData"]["metricName"],
        "http.server.request.duration"
    );
    let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
    let breached = &criteria[0]["value"];
    assert_eq!(breached["monitorStatusId"], offline.to_string());
    assert_eq!(
        breached["filters"][0],
        json!({
            "checkOn": "Metric Value",
            "filterType": "Greater Than Or Equal To",
            "value": 0.5,
            "metricMonitorOptions": { "metricAggregationType": "Any Value", "metricAlias": "a" }
        })
    );
    assert_eq!(breached["createIncidents"], true);
    assert_eq!(breached["createAlerts"], false);
    assert_eq!(
        breached["incidents"][0]["description"],
        "http.server.request.duration crossed threshold 0.5."
    );
    let healthy = &criteria[1]["value"];
    assert_eq!(healthy["monitorStatusId"], operational.to_string());
    assert_eq!(healthy["filters"][0]["filterType"], "Less Than");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_website_monitor_and_its_slo_are_one_plan_approved_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            // The SLO first, as the model asked: the plan still makes the monitor before it.
            Reply::Calls(vec![
                (
                    "set_up_slo",
                    r#"{"monitors":["https://example.com/"],"targetPercentage":99.5}"#,
                ),
                ("set_up_website_monitoring", r#"{"address":"example.com"}"#),
            ]),
            Reply::Answer("example.com is monitored, with a 99.5% SLO [C1]."),
        ]),
        None,
        true,
    )
    .await?;
    f.seed_monitor_statuses().await?;
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    let slo_card = actions
        .as_array()
        .and_then(|actions| {
            actions
                .iter()
                .find(|action| action["toolName"] == "set_up_slo")
        })
        .cloned()
        .ok_or("the SLO's card")?;
    // The monitor the same plan sets up is measured: it does not exist yet.
    assert_eq!(slo_card["status"], "Pending");
    assert_eq!(
        slo_card["title"],
        "Create SLO \"example.com Availability SLO\""
    );
    assert_eq!(
        slo_card["description"],
        "Target: 99.5% over a rolling 30-day window. Measures uptime of \"example.com\"."
    );
    assert_eq!(
        slo_card["words"]["description"][0],
        json!({
            "template": "Target: {{target}} over a rolling {{days}}-day window.",
            "values": { "target": { "figure": 99.5, "isPercent": true }, "days": 30 }
        })
    );
    assert_eq!(
        slo_card["arguments"],
        json!({
            "monitors": ["https://example.com/"],
            "targetPercentage": 99.5,
            "name": "example.com Availability SLO",
            "windowDays": 30
        })
    );

    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "approved": true,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let monitor: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    let slo = sqlx::query(
        r#"SELECT "_id", "name", "sliType", "targetPercentage", "windowType", "windowDays",
                  "multiMonitorMode", "isEnabled", "createdByUserId"
             FROM "ServiceLevelObjective" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    let slo_id: Uuid = slo.try_get("_id")?;
    assert_eq!(
        slo.try_get::<String, _>("name")?,
        "example.com Availability SLO"
    );
    assert_eq!(slo.try_get::<String, _>("sliType")?, "Monitor Uptime");
    assert_eq!(slo.try_get::<String, _>("windowType")?, "Rolling");
    assert_eq!(slo.try_get::<i32, _>("windowDays")?, 30);
    assert_eq!(
        slo.try_get::<String, _>("multiMonitorMode")?,
        "Any Monitor Down"
    );
    assert!(slo.try_get::<bool, _>("isEnabled")?);
    assert_eq!(
        slo.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(f.asker)
    );
    let measured: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "ServiceLevelObjectiveMonitor" WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(measured, vec![monitor]);
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    let statuses: Vec<(String, String)> = actions
        .as_array()
        .map(|actions| {
            actions
                .iter()
                .map(|action| {
                    (
                        action["toolName"].as_str().unwrap_or_default().to_string(),
                        action["status"].as_str().unwrap_or_default().to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        statuses,
        vec![
            ("set_up_slo".to_string(), "Executed".to_string()),
            (
                "set_up_website_monitoring".to_string(),
                "Executed".to_string()
            ),
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_latency_slo_measures_the_services_it_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call(
                "set_up_slo",
                r#"{"services":["checkout","Payments"],"latencyThresholdMs":300,"windowDays":"7"}"#,
            ),
            Reply::Answer("Checkout's latency SLO is set up [C1]."),
            Reply::Call(
                "set_up_slo",
                r#"{"sliType":"request_latency","services":["checkout"]}"#,
            ),
            Reply::Answer("It needs a threshold."),
        ]),
        None,
        true,
    )
    .await?;
    let service: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" ("version", "projectId", "name", "slug")
           VALUES (1, $1, 'Checkout', $2) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(format!("checkout-{}", Uuid::new_v4().simple()))
    .fetch_one(&f.pool)
    .await?;
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    // A latency threshold says what it measures; a service it cannot find is left out.
    assert_eq!(
        actions[0]["description"],
        "Target: 99.9% over a rolling 7-day window. Measures requests for \"Checkout\". Requests within 300 ms count as good."
    );
    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "approved": true,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let (slo_id, name, sli_type, latency): (Uuid, String, String, Option<i32>) = sqlx::query_as(
        r#"SELECT "_id", "name", "sliType", "latencyThresholdInMilliseconds"
             FROM "ServiceLevelObjective" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(name, "Checkout Latency SLO");
    assert_eq!(sli_type, "Request Latency");
    assert_eq!(latency, Some(300));
    let measured: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "serviceId" FROM "ServiceLevelObjectiveService" WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(measured, vec![service]);

    // Without a threshold, a latency SLO is not proposed.
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions, json!([]));
    let told = f
        .llm
        .calls_of(OBSERVABILITY_CHAT_FEATURE)
        .last()
        .and_then(|call| call.messages.last())
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(
        told.contains("Nothing proposed: a Request Latency SLO needs latencyThresholdMs"),
        "{told}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_status_page_is_published_with_the_monitor_its_plan_sets_up() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Calls(vec![
                (
                    "publish_status_page",
                    r#"{"monitors":["https://example.com","nowhere"]}"#,
                ),
                ("set_up_website_monitoring", r#"{"address":"example.com"}"#),
            ]),
            Reply::Answer("Your status page is published [C1]."),
            Reply::Call("publish_status_page", r#"{"monitors":["nowhere"]}"#),
            Reply::Answer("There is nothing to show."),
        ]),
        None,
        true,
    )
    .await?;
    f.seed_monitor_statuses().await?;
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    let card = actions
        .as_array()
        .and_then(|actions| {
            actions
                .iter()
                .find(|action| action["toolName"] == "publish_status_page")
        })
        .cloned()
        .ok_or("the status page's card")?;
    // Named after the project, it shows the monitor the same plan sets up.
    assert_eq!(card["title"], "Publish status page \"Ask AI Status\"");
    assert_eq!(
        card["description"],
        "It is public as soon as it is created: anyone with its link sees the status of the monitors it shows. It shows \"example.com\" (new). Not in this project, so not shown: \"nowhere\"."
    );
    assert_eq!(card["arguments"]["name"], "Ask AI Status");

    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "approved": true,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let monitor: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    let (page, name, created_by): (Uuid, String, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "_id", "name", "createdByUserId" FROM "StatusPage"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(name, "Ask AI Status");
    assert_eq!(created_by, Some(f.asker));
    let resource = sqlx::query(
        r#"SELECT "monitorId", "displayName", "showCurrentStatus", "showUptimePercent",
                  "showStatusHistoryChart"
             FROM "StatusPageResource" WHERE "statusPageId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(page)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(
        resource.try_get::<Option<Uuid>, _>("monitorId")?,
        Some(monitor)
    );
    assert_eq!(resource.try_get::<String, _>("displayName")?, "example.com");
    assert!(resource.try_get::<bool, _>("showCurrentStatus")?);
    assert!(resource.try_get::<bool, _>("showUptimePercent")?);
    assert!(resource.try_get::<bool, _>("showStatusHistoryChart")?);
    let told = f
        .llm
        .calls_of(OBSERVABILITY_CHAT_FEATURE)
        .last()
        .map(|call| {
            call.messages
                .iter()
                .map(|message| message.content.clone())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    assert!(
        told.contains(&format!(
            "Published the status page \"Ask AI Status\" at https://oneuptime.example/status-page/{page}. It is public: anyone with its link sees the status, uptime and history of \"example.com\". Not found, so not shown: nowhere."
        )),
        "{told}"
    );

    // Nothing to show: no card, and nothing made.
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions, json!([]));
    let pages: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPage" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(pages, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_services_recommended_monitors_are_made_once_and_only_of_the_data_it_sends() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Calls(vec![
                (
                    "set_up_service_monitor",
                    r#"{"service":"Checkout","monitor":"errors"}"#,
                ),
                (
                    "set_up_service_monitor",
                    r#"{"service":"checkout","monitor":"slow_requests"}"#,
                ),
            ]),
            Reply::Answer("Checkout's failing requests are watched now [C1]."),
            Reply::Call(
                "set_up_service_monitor",
                r#"{"service":"checkout","monitor":"errors"}"#,
            ),
            Reply::Answer("It is watched already."),
        ]),
        None,
        true,
    )
    .await?;
    let (operational, offline, _) = f.seed_monitor_statuses().await?;
    let service: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" ("version", "projectId", "name", "slug", "lastSeenAt")
           VALUES (1, $1, 'checkout', $2, now()) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(format!("checkout-{}", Uuid::new_v4().simple()))
    .fetch_one(&f.pool)
    .await?;
    // Traces have arrived, metrics have not: no latency monitor, which would never fire.
    sqlx::query(
        r#"INSERT INTO "ProjectMilestone" ("version", "projectId", "milestone", "reachedAt")
           VALUES (1, $1, 'first_traces_received', now())"#,
    )
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    let actions = actions.as_array().cloned().unwrap_or_default();
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert_eq!(
        actions[0]["title"],
        "Create monitor \"checkout - Error Burst\""
    );
    assert_eq!(
        actions[0]["description"],
        "It reads the data checkout sends and opens an alert for your team: alerts never appear on a status page."
    );
    assert_eq!(actions[0]["arguments"]["serviceId"], service.to_string());
    let refused: Option<Value> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ToolCallFailed'"#,
    )
    .bind(asked.run)
    .fetch_optional(&f.pool)
    .await?;
    let refused = refused.unwrap_or(Value::Null);
    assert!(
        refused["errorMessage"]
            .as_str()
            .unwrap_or_default()
            .contains("reads metrics, which this project has not sent yet"),
        "{refused}"
    );

    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "approved": true,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let (name, monitor_type, steps): (String, String, Value) = sqlx::query_as(
        r#"SELECT "name", "monitorType", "monitorSteps" FROM "Monitor"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(name, "checkout - Error Burst");
    assert_eq!(monitor_type, "Traces");
    let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
    assert_eq!(
        step["traceMonitor"]["telemetryServiceIds"],
        json!([{ "_type": "ObjectID", "value": service.to_string() }])
    );
    assert_eq!(step["traceMonitor"]["spanStatuses"], json!([2]));
    let breached = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
    assert_eq!(breached["monitorStatusId"], offline.to_string());
    assert_eq!(breached["createAlerts"], true);
    assert_eq!(breached["createIncidents"], false);
    assert_eq!(
        breached["alerts"][0]["title"],
        "[Service] Error Burst - checkout"
    );
    assert_eq!(
        steps["value"]["defaultMonitorStatusId"],
        operational.to_string()
    );

    // Made once: the monitor covers the recommendation now, and none is proposed again.
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions, json!([]));
    let told = f
        .llm
        .calls_of(OBSERVABILITY_CHAT_FEATURE)
        .last()
        .and_then(|call| call.messages.last())
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(
        told.contains("Nothing proposed: the monitor \"checkout - Error Burst\" already watches \"checkout\" this way"),
        "{told}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_monitor_that_cannot_be_set_up_is_said_before_any_card() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call(
                "set_up_monitor",
                r#"{"kind":"port","address":"db.internal"}"#,
            ),
            Reply::Answer("Which port?"),
            Reply::Call(
                "set_up_monitor",
                r#"{"kind":"log","service":"checkout","logSeverity":"error"}"#,
            ),
            Reply::Answer("No such service."),
        ]),
        None,
        true,
    )
    .await?;
    f.seed_monitor_statuses().await?;
    let last_told = |f: &Fixture| {
        f.llm
            .calls_of(OBSERVABILITY_CHAT_FEATURE)
            .last()
            .and_then(|call| call.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default()
    };
    for told in [
        "Nothing proposed: a Port monitor needs a TCP port number between 1 and 65535",
        "Nothing proposed: no telemetry service named \"checkout\" was found in this project.",
    ] {
        let asked = f.ask(watch_port("AskForApproval")).await?;
        assert_eq!(f.finished(asked.run).await?, "Completed");
        let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
        assert_eq!(actions, json!([]));
        let said = last_told(&f);
        assert!(said.contains(told), "{said}");
    }
    assert!(f.monitors().await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denied_card_makes_nothing_and_the_answer_goes_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call("set_up_website_monitoring", r#"{"address":"example.com"}"#),
            Reply::Answer("Nothing was set up."),
        ]),
        None,
        true,
    )
    .await?;
    f.seed_monitor_statuses().await?;
    // Auto-run asks too: a setup action waits for the person in every mode.
    let asked = f.ask(monitor_it("AutoRun")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "decisions": [{ "toolCallId": "call-set_up_website_monitoring", "approved": false }]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    assert!(f.monitors().await?.is_empty());
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions[0]["status"], "Denied");
    assert_eq!(actions[0]["resultSummary"], "Denied by the user.");
    let events = f.event_types(asked.run).await?;
    assert!(
        events.iter().any(|(_, kind)| kind == "ActionDenied"),
        "{events:?}"
    );
    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let told = calls
        .last()
        .and_then(|call| call.messages.last())
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(told.starts_with("The user DENIED this action"), "{told}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_only_conversation_is_offered_no_action_and_makes_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call("set_up_website_monitoring", r#"{"address":"example.com"}"#),
            Reply::Answer("This conversation only reads."),
        ]),
        None,
        true,
    )
    .await?;
    f.seed_monitor_statuses().await?;
    let asked = f.ask(monitor_it("ReadOnly")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    assert!(!offered_to_model(&f.llm).contains(&"set_up_website_monitoring".to_string()));
    assert!(f.monitors().await?.is_empty());
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions[0]["status"], "Denied");
    assert_eq!(
        actions[0]["resultSummary"],
        "This conversation is read-only."
    );
    assert_eq!(actions[0]["requiresApproval"], false);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_action_that_cannot_be_made_is_never_shown_to_be_approved() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call("set_up_website_monitoring", r#"{"address":"example.com"}"#),
            Reply::Answer("Your team blocks it."),
            Reply::Call(
                "set_up_website_monitoring",
                r#"{"address":"not an address"}"#,
            ),
            Reply::Answer("That is no address."),
        ]),
        None,
        true,
    )
    .await?;
    f.seed_monitor_statuses().await?;
    // A team of theirs blocks creating monitors: refused before any card, in the turn's words.
    f.resolver.set_user_tenant_permissions(
        f.colleague.to_string(),
        f.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("CreateProjectMonitor"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let (status, reply) = f
        .post_as(
            f.colleague,
            f.project,
            "send-message",
            monitor_it("AskForApproval"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let run = Uuid::parse_str(reply["aiRunId"].as_str().unwrap_or_default())?;
    assert_eq!(f.finished(run).await?, "Completed");
    let summary: Option<Value> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ToolCallFailed'"#,
    )
    .bind(run)
    .fetch_optional(&f.pool)
    .await?;
    let summary = summary.unwrap_or(Value::Null);
    assert_eq!(summary["refusal"], "TeamBlock", "{summary}");
    assert_eq!(summary["isAction"], true);
    assert!(f.monitors().await?.is_empty());

    // Not an address: the model is told so instead of a card.
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions, json!([]));
    let calls = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let told = calls
        .last()
        .and_then(|call| call.messages.last())
        .map(|message| message.content.clone())
        .unwrap_or_default();
    assert!(
        told.contains("That is not a web address a website monitor can check."),
        "{told}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_is_refused_before_anything_is_written() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, ScriptedProjectLlm::new(vec![]), None).await?;
    let others = seed_provider(&f.pool, Some(f.other_project), false).await?;
    let refusals = [
        (json!({ "content": "   " }), "Message content is required."),
        (json!({ "content": 42 }), "Message content is required."),
        (
            json!({ "content": "x".repeat(8_001) }),
            "Message is too long. Maximum length is 8000 characters.",
        ),
        (
            json!({ "content": "Hi", "llmProviderId": others.to_string() }),
            "The selected LLM provider is not available for this project.",
        ),
        (
            json!({ "content": "Hi", "llmProviderId": "not-an-id" }),
            "The selected LLM provider is not available for this project.",
        ),
        (
            json!({ "content": "Hi", "conversationId": Uuid::new_v4().to_string() }),
            "Conversation not found.",
        ),
    ];
    for (body, refusal) in refusals {
        let (status, reply) = f.post("send-message", body).await?;
        assert_eq!(
            (status, error_of(&reply)),
            (StatusCode::BAD_REQUEST, Some(refusal)),
            "{reply}"
        );
    }
    let conversations: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIConversation" WHERE "projectId" = $1"#)
            .bind(f.project)
            .fetch_one(&f.pool)
            .await?;
    assert_eq!(conversations, 0);

    // A project that switched OneUptime AI off.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&f.pool)
        .await?;
    let (status, reply) = f.post("send-message", the_question("Hi")).await?;
    assert_eq!(
        (status, error_of(&reply)),
        (StatusCode::BAD_REQUEST, Some(AI_DISABLED_MESSAGE))
    );
    assert!(f.llm.seen.lock().is_empty());

    // A provider OneUptime offers every project is one the project may use.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&f.pool)
        .await?;
    let global = seed_provider(&f.pool, None, true).await?;
    let asked = f
        .ask(json!({ "content": "Hi", "llmProviderId": global.to_string() }))
        .await?;
    f.finished(asked.run).await?;
    assert!(f
        .llm
        .calls_of(OBSERVABILITY_CHAT_FEATURE)
        .iter()
        .all(|call| call.llm_provider_id == Some(global)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_ai_switched_off_on_the_server_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, ScriptedProjectLlm::new(vec![]), Some("monitors")).await?;
    for (route, body) in [
        ("send-message", the_question("Hi")),
        (
            "cancel-run",
            json!({ "conversationId": Uuid::new_v4().to_string() }),
        ),
        (
            "rename-conversation",
            json!({ "conversationId": Uuid::new_v4().to_string(), "title": "x" }),
        ),
    ] {
        let (status, reply) = f.post(route, body).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{route}: {reply}");
        let refusal = error_of(&reply).unwrap_or_default();
        assert!(
            refusal.starts_with("Ask AI is switched off on this server."),
            "{route}: {reply}"
        );
    }
    assert!(f.llm.seen.lock().is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_model_call_ends_the_answer_saying_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(
        pool,
        ScriptedProjectLlm::new(vec![Reply::Fail("The provider refused the request.")]),
        None,
    )
    .await?;
    let asked = f.ask(the_question("Why is checkout slow?")).await?;
    assert_eq!(f.finished(asked.run).await?, "Error");
    assert_eq!(
        f.text(
            r#"SELECT "errorMessage" FROM "AIRun" WHERE "_id" = $1"#,
            asked.run
        )
        .await?
        .as_deref(),
        Some("The provider refused the request.")
    );
    let message = sqlx::query(
        r#"SELECT "status", "errorMessage" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(asked.assistant_message)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(message.try_get::<String, _>("status")?, "Error");
    assert_eq!(
        message
            .try_get::<Option<String>, _>("errorMessage")?
            .as_deref(),
        Some("The provider refused the request.")
    );
    let events = f.events_once(asked.run, "RunFailed").await?;
    assert!(
        events.contains(&(2, "LlmCallFailed".to_string())),
        "{events:?}"
    );
    assert_eq!(events.last(), Some(&(100_000, "RunFailed".to_string())));
    // A failed turn names nothing.
    assert!(f.llm.calls_of(CHAT_TITLE_FEATURE).is_empty());
    Ok(())
}

/// Reads one test page, of `run`, for `asker` alone, who sent it to herself: one that Ana
/// answered on her phone.
#[derive(Debug)]
struct AnsweredTestPage {
    run: Uuid,
    asker: Uuid,
}

#[async_trait]
impl IncidentsToolReader for AnsweredTestPage {
    async fn setup_health(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _include_dismissed: bool,
    ) -> Result<IncidentsToolRead, String> {
        Err("Nobody asks for Setup Health here.".to_string())
    }

    async fn who_is_told(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _monitor: &str,
    ) -> Result<IncidentsToolRead, String> {
        Err("Nobody asks who is told here.".to_string())
    }

    async fn reach_of(
        &self,
        _project_id: Uuid,
        _user_id: Uuid,
    ) -> Result<Option<ou_notifications::paging_methods::Reach>, String> {
        Ok(None)
    }

    async fn test_page_result(
        &self,
        _project_id: Uuid,
        props: &InteractionProps,
        execution_log_id: Uuid,
    ) -> Result<Map<String, Value>, DbError> {
        if execution_log_id != self.run || props.user_id != Some(self.asker.to_string()) {
            return Err(DbError::BadData("Test page not found.".to_string()));
        }
        let result = json!({
            "kind": "Self", "recordKind": "Incident", "severityName": "Critical",
            "status": "Acknowledged", "acknowledgedByName": "Ana", "acknowledgedChannel": "SMS",
            "startedAt": "2026-12-25T10:15:00.123456Z",
            "steps": [{
                "userId": self.asker, "userName": "Ana", "status": "Acknowledged",
                "deliveries": [{ "channel": "SMS", "status": "Acknowledged" }],
            }],
        });
        Ok(result.as_object().cloned().unwrap_or_default())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_test_page_sent_from_an_answer_is_recorded_on_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let script = vec![
        Reply::Answer("Try a test page."),
        Reply::Answer("Yes: Ana acknowledged it by SMS."),
    ];
    let f = fixture(pool, ScriptedProjectLlm::new(script), None).await?;
    let asked = f.ask(the_question("Will I get paged?")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let message = asked.assistant_message.to_string();

    let (status, reply) = f
        .post(
            "message-test-page",
            json!({ "messageId": message, "executionLogId": Uuid::new_v4().to_string() }),
        )
        .await?;
    assert_eq!(
        (status, error_of(&reply)),
        (
            StatusCode::BAD_REQUEST,
            Some("This answer offers no test page.")
        )
    );

    // An answer that offers one to the person themselves (written before this server).
    let card = json!([{ "type": "ResourceCard", "title": "You", "data": { "testPage": { "kind": "self" } } }]);
    sqlx::query(r#"UPDATE "AIConversationMessage" SET "widgets" = $2 WHERE "_id" = $1"#)
        .bind(asked.assistant_message)
        .bind(&card)
        .execute(&f.pool)
        .await?;
    // Which test pages the person may read, the reader of their results says (#18871).
    let log = Uuid::new_v4();
    install_incidents_tool_reader(Arc::new(AnsweredTestPage {
        run: log,
        asker: f.asker,
    }));

    let refusals = [
        (
            json!({ "executionLogId": log.to_string() }),
            "A message id is required.",
        ),
        (
            json!({ "messageId": message }),
            "A test page's run id is required.",
        ),
        (
            json!({ "messageId": message, "executionLogId": Uuid::new_v4().to_string() }),
            "Test page not found.",
        ),
    ];
    for (body, refusal) in refusals {
        let (status, reply) = f.post("message-test-page", body).await?;
        assert_eq!(
            (status, error_of(&reply)),
            (StatusCode::BAD_REQUEST, Some(refusal)),
            "{reply}"
        );
    }

    let (status, reply) = f
        .post(
            "message-test-page",
            json!({ "messageId": message, "executionLogId": log.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["messageId"], json!(message));
    assert_eq!(reply["testPage"]["executionLogId"], json!(log.to_string()));
    let sent_at = reply["testPage"]["sentAt"].as_str().unwrap_or_default();
    assert_eq!(sent_at, "2026-12-25T10:15:00.123Z");
    let widgets: Option<Value> =
        sqlx::query_scalar(r#"SELECT "widgets" FROM "AIConversationMessage" WHERE "_id" = $1"#)
            .bind(asked.assistant_message)
            .fetch_one(&f.pool)
            .await?;
    let widgets = widgets.unwrap_or_default();
    assert_eq!(widgets[0]["data"]["testPage"]["kind"], json!("self"));
    assert_eq!(
        widgets[0]["data"]["testPage"]["sent"],
        reply["testPage"].clone()
    );

    // The next answer is written from what became of it (#18768).
    let next = f
        .ask(json!({
            "content": "Did the test page reach Ana?",
            "conversationId": asked.conversation.to_string(),
        }))
        .await?;
    assert_eq!(f.finished(next.run).await?, "Completed");
    let chat = f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let messages = chat.last().map(|call| call.messages.as_slice());
    let earlier = messages
        .unwrap_or_default()
        .iter()
        .find(|message| message.role == MessageRole::Assistant)
        .ok_or("the model does not read the earlier answer")?;
    for said in [
        "Try a test page.\n\n[A test page was sent from this answer. What became of it, read now:\n",
        format!("sentAt={sent_at}").as_str(),
        "acknowledgedBy=Ana | acknowledgedFrom=SMS",
        "- person=Ana | status=Acknowledged | messages=SMS Acknowledged]",
    ] {
        assert!(earlier.content.contains(said), "{said}: {earlier:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_decided_from_the_approval_inbox_resumes_its_turn() -> TestResult {
    use ou_ai::unified_approval::{
        build_unified_approval_router, AskAiApprovals, UnifiedApprovalState,
    };

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call(
                "set_up_website_monitoring",
                r#"{"address":"https://api.example.com/health","isApi":true}"#,
            ),
            Reply::Answer("The API is monitored now."),
        ]),
        None,
        true,
    )
    .await?;
    f.seed_monitor_statuses().await?;
    let asked = f.ask(monitor_it("AskForApproval")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );

    let inbox = build_unified_approval_router(Arc::new(
        UnifiedApprovalState::new(Arc::clone(&f.state)).with_source(Arc::new(
            AskAiApprovals::new(Arc::clone(&f.service)).with_turns(Arc::clone(&f.state)),
        )),
    ));
    let call = |method: Method, uri: &str, body: Option<Value>| -> Result<Request<Body>, Failure> {
        Ok(Request::builder()
            .method(method)
            .uri(uri)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", f.session(f.asker)?),
            )
            .header("tenantid", f.project.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(
                &body.unwrap_or(Value::Null),
            )?))?)
    };
    let read = |response: axum::response::Response| async move {
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok::<(StatusCode, Value), Failure>((status, serde_json::from_slice(&bytes)?))
    };
    let (status, listed) = read(
        inbox
            .clone()
            .oneshot(call(
                Method::POST,
                "/api/unified-approval/list",
                Some(json!({})),
            )?)
            .await?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let source_record_id = format!("{}:{}", asked.conversation, asked.assistant_message);
    let item = listed["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["sourceRecordId"] == json!(source_record_id))
        })
        .cloned()
        .ok_or("the answer is listed")?;
    assert_eq!(item["canCurrentUserApprove"], json!(true), "{item}");

    let (status, decided) = read(
        inbox
            .oneshot(call(
                Method::POST,
                "/api/unified-approval/decide",
                Some(json!({
                    "engine": "AskAi",
                    "sourceRecordId": source_record_id,
                    "action": "Approve",
                    "planFingerprint": item["planFingerprint"],
                })),
            )?)
            .await?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{decided}");
    assert_eq!(decided["status"], json!("Approved"), "{decided}");
    assert_eq!(
        decided["message"],
        json!("Ask AI actions approved and turn resumed.")
    );
    assert_eq!(
        decided["engineResult"]["aiRunId"],
        json!(asked.run.to_string())
    );
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    assert_eq!(
        f.monitors().await?,
        vec!["api.example.com/health".to_string()]
    );
    let kind: Option<String> = sqlx::query_scalar(
        r#"SELECT "monitorType" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_optional(&f.pool)
    .await?;
    assert_eq!(kind.as_deref(), Some("API"));
    Ok(())
}

/// What a person asks to have a workflow built.
fn build_it(permission_mode: &str) -> Value {
    json!({
        "content": "When a workflow is run by hand, post to Slack.",
        "permissionMode": permission_mode,
        "language": "en"
    })
}

/// The draft the scripted model writes: a manual trigger, then a Slack message whose webhook
/// URL it leaves for the person to fill in.
const SLACK_DRAFT: &str = r#"{
    "name": "Tell Slack",
    "description": "Posts to Slack when run by hand.",
    "steps": [
        { "id": "start", "componentId": "manual" },
        { "id": "tell", "componentId": "slack-send-message-to-channel", "arguments": { "text": "Started by hand" } }
    ],
    "connections": [{ "from": "start", "to": "tell" }]
}"#;

/// The project's workflows: name, whether it is on, who made it and its graph.
async fn workflows(f: &Fixture) -> Result<Vec<(String, bool, Option<Uuid>, Value)>, Failure> {
    let rows = sqlx::query(
        r#"SELECT "name", "isEnabled", "createdByUserId", "graph" FROM "Workflow"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "name""#,
    )
    .bind(f.project)
    .fetch_all(&f.pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("name")?,
                row.try_get::<Option<bool>, _>("isEnabled")?
                    .unwrap_or(false),
                row.try_get("createdByUserId")?,
                row.try_get::<Option<Value>, _>("graph")?
                    .unwrap_or(Value::Null),
            ))
        })
        .collect()
}

/// What the model was told in answer to each call, by the call's id.
fn told_for(llm: &ScriptedProjectLlm, call_id: &str) -> String {
    llm.calls_of(OBSERVABILITY_CHAT_FEATURE)
        .last()
        .and_then(|call| {
            call.messages
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some(call_id))
                .map(|message| message.content.clone())
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_run_builds_a_workflow_at_once_from_the_draft_it_checked() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call("find_workflow_components", r#"{"query":"slack message"}"#),
            Reply::Call("check_workflow_draft", SLACK_DRAFT),
            Reply::Call("create_workflow", SLACK_DRAFT),
            Reply::Answer("Tell Slack is made, turned off [C3]."),
        ]),
        None,
        true,
    )
    .await?;
    let asked = f.ask(build_it("AutoRun")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let offered = offered_to_model(&f.llm);
    for tool in [
        "find_workflow_components",
        "check_workflow_draft",
        "create_workflow",
    ] {
        assert!(offered.contains(&tool.to_string()), "{tool} in {offered:?}");
    }

    // Read by Ask AI itself, as the person: the toolbox was never asked.
    assert!(f.tools.seen.lock().is_empty());
    let found = told_for(&f.llm, "call-find_workflow_components");
    assert!(found.contains("slack-send-message-to-channel"), "{found}");
    let checked = told_for(&f.llm, "call-check_workflow_draft");
    assert!(
        checked.contains("This draft can be saved. The Builder would say:\n- tell: \"Slack Incoming Webhook URL\" is required but empty."),
        "{checked}"
    );

    // Made at once, as the person, turned off, from the draft's graph.
    let made = workflows(&f).await?;
    assert_eq!(made.len(), 1, "{made:?}");
    let (name, is_enabled, created_by, graph) = &made[0];
    assert_eq!(name, "Tell Slack");
    assert!(!is_enabled);
    assert_eq!(*created_by, Some(f.asker));
    let steps: Vec<(Value, Value)> = graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|node| {
            (
                node["data"]["id"].clone(),
                node["data"]["metadataId"].clone(),
            )
        })
        .collect();
    assert_eq!(
        steps,
        [
            (json!("start"), json!("manual")),
            (json!("tell"), json!("slack-send-message-to-channel")),
        ]
    );
    assert_eq!(graph["edges"][0]["sourceHandle"], "success");
    let trigger: Option<String> = sqlx::query_scalar(
        r#"SELECT "triggerId" FROM "Workflow" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(trigger.as_deref(), Some("manual"));

    // No card: the action was approved by the mode and ran.
    let (status, actions, citations) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(status, "Completed");
    let action = &actions[0];
    assert_eq!(action["toolName"], "create_workflow");
    assert_eq!(action["status"], "Executed");
    assert_eq!(action["requiresApproval"], false);
    assert_eq!(action["title"], "Create workflow: Tell Slack");
    assert_eq!(action["resultSummary"], "Created workflow \"Tell Slack\"");
    let labels: Vec<&str> = citations
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|citation| citation["label"].as_str())
        .collect();
    assert_eq!(
        labels,
        [
            "Workflow components",
            "Workflow draft",
            "Created workflow \"Tell Slack\""
        ]
    );
    assert_eq!(citations[2]["target"]["type"], "WorkflowBuilder");
    // Its card: turned off, its steps, and the setting still to fill in.
    let widgets = f.widgets_of(asked.assistant_message).await?;
    let card = &widgets[0];
    assert_eq!(card["title"], "Workflow created");
    assert_eq!(card["citationId"], citations[2]["id"]);
    assert_eq!(card["data"]["resourceType"], "Workflow");
    assert_eq!(card["data"]["heading"], "Tell Slack");
    assert_eq!(
        card["data"]["subheading"],
        "Turned off until someone turns it on"
    );
    assert_eq!(
        card["data"]["fields"],
        json!([
            { "label": "Workflow steps", "value": "Manual, Send Message to Slack" },
            { "label": "Still to fill in", "value": "\"Slack Incoming Webhook URL\" is required but empty." }
        ])
    );
    assert_eq!(card["data"]["link"], citations[2]["target"]);
    assert_eq!(action["widgetId"], "W1");
    let created = told_for(&f.llm, "call-create_workflow");
    assert!(
        created.contains("Created workflow \"Tell Slack\". Its id is "),
        "{created}"
    );
    assert!(
        created.contains("It is turned off: nothing starts it until someone turns it on"),
        "{created}"
    );
    assert!(
        created.contains(
            "The Builder says:\n- tell: \"Slack Incoming Webhook URL\" is required but empty."
        ),
        "{created}"
    );
    let events = f.event_types(asked.run).await?;
    assert!(
        !events.iter().any(|(_, kind)| kind == "ApprovalRequested"),
        "{events:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workflow_waits_for_its_card_when_the_conversation_asks_to_act() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call("create_workflow", SLACK_DRAFT),
            Reply::Answer("Tell Slack is made [C1]."),
        ]),
        None,
        true,
    )
    .await?;
    let asked = f.ask(build_it("AskForApproval")).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    assert!(workflows(&f).await?.is_empty());
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    let action = &actions[0];
    assert_eq!(action["status"], "Pending");
    assert_eq!(action["requiresApproval"], true);
    assert_eq!(action["title"], "Create workflow: Tell Slack");
    assert_eq!(
        action["description"],
        "Steps: Manual, Send Message to Slack. It starts turned off, so nothing runs until someone turns it on."
    );
    assert_eq!(
        action["words"]["describedArguments"],
        json!(["steps", "connections"])
    );
    // What runs is what the model wrote: an ordinary action takes its arguments whole.
    assert_eq!(action["arguments"]["name"], "Tell Slack");
    assert_eq!(
        action["arguments"]["steps"][1]["componentId"],
        "slack-send-message-to-channel"
    );

    let (status, reply) = f
        .post(
            "respond-to-approval",
            json!({
                "conversationId": asked.conversation.to_string(),
                "assistantMessageId": asked.assistant_message.to_string(),
                "approved": true,
                "language": "en"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let made = workflows(&f).await?;
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(made[0].0, "Tell Slack");
    assert!(!made[0].1);
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions[0]["status"], "Executed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_draft_that_cannot_be_saved_makes_no_workflow_and_says_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture_with(
        pool,
        ScriptedProjectLlm::new(vec![
            Reply::Call(
                "create_workflow",
                r#"{"name":"Broken","steps":[{"id":"tell","componentId":"slack-send-message-to-channel"}],"connections":[]}"#,
            ),
            Reply::Answer("It could not be made."),
        ]),
        None,
        true,
    )
    .await?;
    let asked = f.ask(build_it("AutoRun")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    assert!(workflows(&f).await?.is_empty());
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions[0]["status"], "Failed");
    let told = told_for(&f.llm, "call-create_workflow");
    assert!(
        told.starts_with("Error executing create_workflow: Nothing was saved. Fix these and try again: A workflow starts from a trigger, and no step here is one."),
        "{told}"
    );
    Ok(())
}

/// A span of `service`'s, as the trace ingest writes one.
fn span_of(project: Uuid, service: Uuid, trace: &str, name: &str) -> Value {
    let at = chrono::Utc::now() - chrono::Duration::minutes(5);
    let end = at + chrono::Duration::milliseconds(30);
    let time = |at: chrono::DateTime<chrono::Utc>| at.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
    let nanos = |at: chrono::DateTime<chrono::Utc>| at.timestamp_nanos_opt().unwrap_or(0);
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": service.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "startTime": time(at),
        "endTime": time(end),
        "startTimeUnixNano": nanos(at),
        "endTimeUnixNano": nanos(end),
        "durationUnixNano": 30_000_000,
        "traceId": trace,
        "spanId": format!("{:016x}", nanos(at)),
        "statusCode": 0,
        "name": name,
        "kind": "SPAN_KIND_SERVER",
        "isRootSpan": true,
        "events": "[]",
        "links": "[]",
        "attributes": {},
        "entityKeys": [],
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

/// The trace of a person's chat with the company's Claude Enterprise.
const CHAT_TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
/// What the scripted model asks for, then answers.
fn reading_traces() -> Vec<Reply> {
    vec![
        Reply::Call("query_traces", "{}"),
        Reply::Call(
            "get_trace",
            r#"{"traceId":"4bf92f3577b34da6a3ce929d0e0e4736"}"#,
        ),
        Reply::Answer("The checkout is fine [C1]."),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_members_trace_tools_leave_out_the_company_ai_tools_chats() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    let (ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3"]).await?);
    let server = ch_db.server();
    let telemetry: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);
    let mut script = reading_traces();
    script.extend(reading_traces());
    let f = fixture_reading(pool, ScriptedProjectLlm::new(script), telemetry).await?;
    let mut services = Vec::new();
    for name in ["checkout", "assistant", "copilot"] {
        let service: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, $2, $3) RETURNING "_id""#,
        )
        .bind(f.project)
        .bind(name)
        .bind(format!("{name}-{}", Uuid::new_v4().simple()))
        .fetch_one(&f.pool)
        .await?;
        services.push(service);
    }
    let (checkout, assistant, copilot) = (services[0], services[1], services[2]);
    // The company's Claude Enterprise and Microsoft 365 Copilot: their people's chats are kept
    // as each connection's service's spans, which only the project's owners and admins read.
    for (name, provider, service) in [
        ("Claude", "claude-enterprise", assistant),
        ("Copilot", "microsoft-365-copilot", copilot),
    ] {
        sqlx::query(
            r#"INSERT INTO "LlmObservabilityConnection" (version, "projectId", name, provider,
                   secrets, "serviceId", "conversationReaders")
               VALUES (1, $1, $2, $3, '{}', $4, 'admins')"#,
        )
        .bind(f.project)
        .bind(name)
        .bind(provider)
        .bind(service)
        .execute(&f.pool)
        .await?;
    }
    let spans = [
        span_of(
            f.project,
            checkout,
            "0af7651916cd43dd8448eb211c80319c",
            "GET /checkout",
        ),
        span_of(
            f.project,
            assistant,
            CHAT_TRACE,
            "chat: what is the refund policy",
        ),
        span_of(
            f.project,
            copilot,
            "5c1d6e0a9f3b4e7d8a2c6b1e0f9d8c7b",
            "chat: summarise the board pack",
        ),
    ];
    let rows = spans
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", rows.as_bytes())
        .await?;

    // A member of the project, not an owner or an admin, asks: neither tool reads the chats.
    let (status, reply) = f
        .post_as(
            f.colleague,
            f.project,
            "send-message",
            the_question("Is the checkout slow?"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let run = Uuid::parse_str(reply["aiRunId"].as_str().ok_or("no run")?)?;
    assert_eq!(f.finished(run).await?, "Completed");
    let traces = told_for(&f.llm, "call-query_traces");
    assert!(traces.contains("GET /checkout"), "{traces}");
    for left_out in ["refund", "board pack"] {
        assert!(!traces.contains(left_out), "{left_out}: {traces}");
    }
    for service in [assistant, copilot] {
        assert!(!traces.contains(&service.to_string()), "{traces}");
    }
    let chat = told_for(&f.llm, "call-get_trace");
    assert!(!chat.contains("refund"), "{chat}");
    assert!(!chat.contains(&assistant.to_string()), "{chat}");
    assert!(chat.contains("(0 spans)\n(no data found)"), "{chat}");

    // The project's owner reads them, as Node let them.
    let asked = f.ask(the_question("Is the checkout slow?")).await?;
    assert_eq!(f.finished(asked.run).await?, "Completed");
    let traces = told_for(&f.llm, "call-query_traces");
    for read in ["GET /checkout", "refund", "board pack"] {
        assert!(traces.contains(read), "{read}: {traces}");
    }
    let chat = told_for(&f.llm, "call-get_trace");
    assert!(chat.contains("refund"), "{chat}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn billing_plan_unpaid_provider_switch_and_concurrent_race_on_send() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, true).await?;
    let asker = seed_user(&pool).await?;
    let provider_a = seed_provider(&pool, Some(project), false).await?;
    let provider_b = seed_provider(&pool, Some(project), false).await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(["ask", "ai", "bill"].join("-")));
    resolver.set_user_tenant_permissions(
        asker.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    // Two initial permits let runs 1 and 2 finish, then hold run 3 in-flight so the concurrent
    // send-message call hits busy_runs / cancel_raced_run deterministically.
    let gate = Arc::new(tokio::sync::Semaphore::new(2));
    let llm = Arc::new(ScriptedProjectLlm::gated(
        vec![
            Reply::Answer("First answer."),
            Reply::Answer("Second answer on provider B."),
            Reply::Answer("Third answer."),
            Reply::Answer("Fourth answer."),
        ],
        Arc::clone(&gate),
    ));
    let tools = Arc::new(RecordingTools::default());
    let static_provider = Arc::new(StaticProvider::default());
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let pipelines = PgAiPipelinesStore::with_service(pool.clone(), service);
    let billing_store = Arc::new(InMemoryAiStore::new());
    let live_billing = AiBilling::new(
        Arc::clone(&billing_store) as Arc<dyn ou_ai::store::ProjectAiStore>,
        RechargeGuard::without_valkey(),
        true,
        None,
    );
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let state = Arc::new(
        AiState::with_pipeline_store(
            static_provider_config(),
            billing,
            Arc::clone(&static_provider) as Arc<dyn LlmCompletionBackend>,
            Arc::new(pipelines) as Arc<dyn AiPipelineStore>,
        )
        .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
        .with_project_llm(Arc::clone(&llm) as Arc<dyn ProjectLlm>)
        .with_observability_executor(Arc::clone(&tools) as Arc<dyn ObservabilityToolExecutor>)
        .with_live_billing(
            live_billing,
            Arc::clone(&billing_store) as Arc<dyn ou_ai::store::ProjectAiStore>,
        ),
    );
    let app = build_app_pipelines_router(Arc::clone(&state));
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: asker.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;

    let send = |body: Value| {
        let app = app.clone();
        let token = token.clone();
        async move {
            let request = Request::builder()
                .method(Method::POST)
                .uri("/api/ai-chat/send-message")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("tenantid", project.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&body)?))?;
            let response = app.oneshot(request).await?;
            let status = response.status();
            let bytes = response.into_body().collect().await?.to_bytes();
            let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<_, Failure>((status, parsed))
        }
    };

    // 1. Free plan refused when billing is enabled.
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (status, body) = send(the_question("Hello?")).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(
        body["error"],
        json!("Please upgrade your plan to Growth to use AI chat.")
    );

    // 2. Unpaid Growth subscription refused when billing is enabled.
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: true,
        requires_sso: false,
    });
    let (status, body) = send(the_question("Hello?")).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(
        body["error"],
        json!("Your subscription is unpaid. Please update your payment method to use AI chat.")
    );

    // 3. Paid Growth plan succeeds with provider A, then switching to provider B updates AIConversation.
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (status, first) = send(json!({
        "content": "First question",
        "llmProviderId": provider_a.to_string(),
        "language": "en",
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let conversation_id = Uuid::parse_str(first["conversationId"].as_str().ok_or("no conv")?)?;
    let run_1 = Uuid::parse_str(first["aiRunId"].as_str().ok_or("no run")?)?;
    for _ in 0..400 {
        let st: String = sqlx::query_scalar(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_1)
            .fetch_one(&pool)
            .await?;
        if st == "Completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let (status, second) = send(json!({
        "content": "Switch provider now",
        "conversationId": conversation_id.to_string(),
        "llmProviderId": provider_b.to_string(),
        "language": "en",
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    let saved_provider: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "llmProviderId" FROM "AIConversation" WHERE "_id" = $1"#)
            .bind(conversation_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(saved_provider, Some(provider_b));
    let run_2 = Uuid::parse_str(second["aiRunId"].as_str().ok_or("no run 2")?)?;
    for _ in 0..400 {
        let st: String = sqlx::query_scalar(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_2)
            .fetch_one(&pool)
            .await?;
        if st == "Completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // 4. Two concurrent send-message requests on the same conversation: at most one wins, the
    //    other is rejected either at busy_runs or via cancel_raced_run while the first is gated.
    let req_body = json!({
        "content": "Concurrent race",
        "conversationId": conversation_id.to_string(),
        "language": "en",
    });
    let (r1, r2) = tokio::join!(send(req_body.clone()), send(req_body));
    let (s1, b1) = r1?;
    let (s2, b2) = r2?;
    gate.add_permits(2);
    assert!(
        (s1 == StatusCode::OK && s2 == StatusCode::BAD_REQUEST)
            || (s2 == StatusCode::OK && s1 == StatusCode::BAD_REQUEST),
        "expected one 200 and one 400: ({s1}, {b1}) vs ({s2}, {b2})"
    );
    Ok(())
}
