//! AI routers, Code tasks/connections, analytics API, cloud cost routes, and MCP server feature-set mounts.

use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_host_commits::CodeHostCommits;
use std::sync::Arc;

use axum::Router;
use ou_ai::auto_remediation::pull_request_notes::{FixPullRequestNotes, PullRequestOpened};
use ou_ai::code_task::readiness::{build_ai_readiness_router, CodeFixReadiness};
use ou_ai::external_mcp::check::ExternalMcpSettings;
use ou_ai::external_mcp::store::PgExternalMcpServerStore;
use ou_ai::external_mcp::toolkit::ExternalMcpAccess;
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::compatible_query_limit::CompatibleQueryRateLimit;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::scope::SnappedWindowCache;
use ou_analytics_api::telemetry_exception_ai::{
    build_telemetry_exception_ai_router, TelemetryExceptionAiState,
};
use ou_analytics_api::{analytics_router, AnalyticsApiState, AnalyticsRealtimeEmitter};
use ou_base_api::AuthResolver;
use ou_config::{DatastoreConfig, EnvSource, FeatureSet};
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::server_products::ServerProducts;
use ou_domain_core::cloud_budgets::routes::{routes as cloud_budget_routes, BudgetRoutesState};
use ou_domain_core::cloud_cost_groups::routes::{
    routes as cloud_cost_group_routes, CostGroupRoutesState,
};
use ou_domain_core::cloud_cost_reports::routes::{
    routes as cloud_cost_report_routes, ReportRoutesState,
};
use ou_domain_core::cloud_cost_reports::sender::ReportReader;
use ou_domain_core::cloud_tags::routes::{routes as cloud_tag_routes, CoverageRoutesState};
use ou_domain_platform::data_security::fix_pull_requests::IssuePullRequestNotes;
use ou_mcp::{
    CimdResolver, McpCatalog, McpOAuthConfig, McpOAuthServer, McpRateLimiter, McpState,
    PgApiKeyVerifier, PgLiveAccessChecker, PgMcpAuditStore, PgMcpBackend, PgMcpOAuthStore,
    PgProjectDirectory, PgProjectEventAccessGuard, WritePolicy,
};
use ou_runbook::{DefaultWorkerStepExecutor, PgRunbookServerState, ServerSecurityConfig};
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, McpOAuthRateLimitConfig, RateLimitStore,
    RequestBodyLimit, WrongComponentKeyLimit,
};

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::keys;
use crate::mcp_docs::McpDocs;

use super::core_and_notifications::ANALYTICS_ROUTER;
use super::shared_wiring::{SharedWiring, WiringParts};
use super::*;

/// The project's AI, as every part of the server uses it: its store, what its use is counted
/// and billed with, and the one service every model call goes through.
#[derive(Clone)]
pub(crate) struct AiCore {
    pub(super) store: Arc<ou_ai::store::pg::PgAiStore>,
    pub(super) usage: ou_ai::usage::AiUsage,
    pub(super) billing: ou_ai::billing::AiBilling,
    pub(super) llm: Arc<dyn ou_ai::LlmCompletionBackend>,
    pub(crate) ai_service: Arc<ou_ai::AiService>,
    pub(super) notifier: Arc<dyn ou_ai::notifications::AiNotificationSender>,
    pub(super) dashboard_url: String,
    pub(super) has_charger: bool,
}

/// The project's AI on `parts`. Every model call of the server goes through it - the API's, the
/// chat's, and those of the jobs, the runbooks and the workflows - so all of them are held to
/// the same rules: AI credits are recharged and their owners told, a failed charge is said in
/// the operator's Slack channel (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`), and a
/// provider at a private address is refused where
/// [`WiringParts::blocks_private_addresses`] says so.
pub(super) fn build_ai_core(parts: WiringParts<'_>) -> AiCore {
    let store = Arc::new(ou_ai::store::pg::PgAiStore::new(
        parts.datastores.postgres.clone(),
        parts.database.service(),
    ));
    let counter = match parts.datastores.cache.clone() {
        Some(valkey) => ou_ai::daily_usage::AiDailyUsageCounter::on_valkey(valkey.client().clone()),
        None => ou_ai::daily_usage::AiDailyUsageCounter::without_valkey(),
    };
    let guard = ou_ai::billing::RechargeGuard::new(
        parts.datastores.cache_backend(),
        parts.datastores.distributed_lock(),
    );
    let billing_enabled = crate::billing_enabled(parts.env);
    let usage = ou_ai::usage::AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        counter,
        billing_enabled,
    );
    let mail = Arc::new(crate::mail::mail_service(
        parts.config,
        parts.env,
        parts.database,
        Some(parts.datastores.cache_backend()),
    ));
    let notifier = crate::ai_billing::build_ai_notifier(mail);
    let dashboard_url = parts.dashboard_url();
    let charger = parts.billing_provider().map(|provider| {
        Arc::new(crate::ai_billing::BillingProviderAiCreditCharger::new(
            provider,
        )) as Arc<dyn ou_ai::billing::AiCreditCharger>
    });
    let has_charger = charger.is_some();
    let billing = ou_ai::billing::AiBilling::new(store.clone(), guard, billing_enabled, charger)
        .with_notifier(Arc::clone(&notifier))
        .with_operator_slack_webhook(
            parts
                .env
                .get_non_empty("NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE"),
        )
        .with_atomic_cache(parts.datastores.atomic_cache());
    let llm: Arc<dyn ou_ai::LlmCompletionBackend> = Arc::new(
        ou_ai::LLMClient::new().with_block_private_addresses(parts.blocks_private_addresses()),
    );
    let ai_service = Arc::new(
        ou_ai::AiService::new(
            store.clone(),
            store.clone(),
            store.clone(),
            usage.clone(),
            billing.clone(),
            Arc::clone(&llm),
        )
        .with_notifier(Arc::clone(&notifier))
        .with_dashboard_url(Some(dashboard_url.clone())),
    );
    AiCore {
        store,
        usage,
        billing,
        llm,
        ai_service,
        notifier,
        dashboard_url,
        has_charger,
    }
}

/// Whether OneUptime AI can fix code in a project (`CodeFixReadiness`): its repositories, read
/// through `readers`, and Runners as OneUptime itself, its AI through `ai`. Global Runners stay
/// out of a repository reached through its connection's own token where
/// [`keeps_connection_tokens_off_global_runners`] says so.
pub(super) fn code_fix_readiness(
    parts: WiringParts<'_>,
    ai: &AiCore,
    readers: ou_ai::code_task::RepositoryReaders,
) -> Arc<CodeFixReadiness> {
    let readiness = CodeFixReadiness::new(
        parts.database.service(),
        parts.datastores.postgres.clone(),
        ai.store.clone(),
        ai.store.clone(),
        ai.billing.clone(),
        keeps_connection_tokens_off_global_runners(parts.env),
    );
    Arc::new(readiness.with_readers(readers))
}

/// What repositories' files are read with: GitHub's as the GitHub App, every other's through
/// its connection and the egress guard.
pub(super) fn repository_readers(parts: WiringParts<'_>) -> ou_ai::code_task::RepositoryReaders {
    let readers = ou_ai::code_task::RepositoryReaders::new(parts.database.service())
        .with_code_hosts(code_hosts(parts));
    match github_app(parts.env) {
        Some(app) => readers.with_github_app(Arc::new(app)),
        None => readers,
    }
}

/// What a repository's shipped commits and pull requests are read with (`get_change_details`,
/// #16581): GitHub's as the GitHub App, every other's through its connection.
pub(super) fn code_host_commits(parts: WiringParts<'_>) -> CodeHostCommits {
    let commits = CodeHostCommits::new(parts.database.service()).with_code_hosts(code_hosts(parts));
    match github_app(parts.env) {
        Some(app) => commits.with_github_app(Arc::new(app)),
        None => commits,
    }
}

/// The GitLab, Forgejo, Gitea and Git servers of the projects' connections, reached through the
/// egress guard.
fn code_hosts(parts: WiringParts<'_>) -> CodeHosts {
    CodeHosts::guarded(parts.database.service(), parts.blocks_private_addresses())
}

/// What the OneUptime AI buttons of an exception's page ask through: the project's AI, and
/// the checks of a fix.
pub(super) struct ExceptionAi {
    pub(super) llm: Arc<dyn ou_ai::ProjectLlm>,
    pub(super) readiness: Arc<CodeFixReadiness>,
}

/// The Code product's routes' name in the report.
const CODE_TASK_ROUTER: &str = "ou_ai::code_task::build_code_task_router (the Code product: /api/code-task repositories, tasks, conversations and progress, and asking AI in a repository, replying to, retrying and stopping its tasks; /api/code-fix-run runs and logs; /api/ai-agent-task-pull-request/outcome-stats; /api/ai-readiness/code-fix; /api/auto-remediation/declared-code-owner, declared-code-change and declared-code-changes, a fix's step asked for in the code that declares it) on PostgreSQL, telling callers apart with the shared PgAuthResolver";

/// Code's connection routes' name in the report.
const CODE_CONNECTION_ROUTER: &str = "ou_ai::code_connect::build_code_connection_router (Code's GitLab, Forgejo, Gitea and Git connections: /api/code-repository-connection repositories, connect, connect-git, list and token) on PostgreSQL, reaching Git servers through the egress guard, telling callers apart with the shared PgAuthResolver";

/// The AI routes' name in the report.
const AI_ROUTER: &str = "ou_ai::build_router (AI daily usage, AI credits, the global and chat LLM providers, investigation rules' retired route; under /api) on PgAiStore and AppCache, telling callers apart with the shared PgAuthResolver";

/// The AI pipeline routes' name in the report.
const AI_PIPELINES_ROUTER: &str = "ou_ai::build_app_pipelines_router (Ask AI chat, investigations, insights, auto remediation, security AI, code-fix server APIs, external MCP and LLM provider tests; under /api) on PgAiPipelinesStore and ServerProducts";

/// What charging for AI credits lacks when no payment provider is configured.
const AI_CHARGES_LACK: &str = "an ou_ai::billing::AiCreditCharger: this edition has no payment provider to charge (requires Enterprise Edition with BILLING_ENABLED=true)";

/// The OneUptime GitHub App this server is on GitHub as, when it is configured with one.
pub(crate) fn github_app(env: &EnvSource) -> Option<ou_ai::GitHubApp> {
    ou_ai::GitHubApp::from_settings(
        env.get_non_empty("GITHUB_APP_ID").as_deref(),
        env.get_non_empty("GITHUB_APP_PRIVATE_KEY").as_deref(),
    )
}

/// Whether the servers a project names - its Git servers, its AI providers - are reached with
/// private addresses kept out: on OneUptime Cloud, and wherever
/// `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` says so (`DataSourceEgressGuard`). A self-hosted server
/// reaches a private address unless that setting is on, so an AI model on the installation's own
/// network (Ollama) works as installed.
pub(crate) fn code_hosts_block_private_addresses(
    env: &EnvSource,
    warnings: &mut Vec<ou_config::ConfigWarning>,
) -> bool {
    crate::billing_enabled(env)
        || env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            false,
            false,
            warnings,
        )
}

/// Whether global Runners stay out of repositories reached with their connection's own token:
/// on OneUptime Cloud, and wherever `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY` says so.
pub(super) fn keeps_connection_tokens_off_global_runners(env: &EnvSource) -> bool {
    crate::billing_enabled(env)
        || env
            .get_non_empty("GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
}

/// Code's tasks (`CodeTaskRuns`): what its routes serve, and what everything else starts a task
/// with - OneUptime AI in the chat, over MCP and in an investigation, a saving's pull request,
/// and the background jobs, which start as OneUptime itself the second round of a regressed fix
/// (#14464), the pull requests AI Insights opens on its own (#14466) and the lasting pull request
/// of a kubectl fix a GitOps controller puts back (#14900).
pub(super) fn code_task_api_state(
    parts: WiringParts<'_>,
    ai: &AiCore,
    readiness: &Arc<CodeFixReadiness>,
    live: &ou_ai::code_fix::live::CodeTaskLive,
    telemetry: Arc<dyn ou_ai::code_task::telemetry::TelemetryReads>,
) -> Arc<ou_ai::code_task::CodeTaskApiState> {
    // The writes are refused while the server has Code switched off (`SERVER_PRODUCTS` and
    // what an admin saved), count Try again presses where every replica counts them, and
    // make a task's turns one at a time under a lock every replica takes.
    let mut warnings = Vec::new();
    let server_products =
        ServerProducts::from_env(parts.database.service(), parts.env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let mut code_state = ou_ai::code_task::CodeTaskApiState::new(
        parts.resolver(),
        parts.database.service(),
        parts.datastores.postgres.clone(),
        ai.store.clone(),
        ai.store.clone(),
        ai.usage.clone(),
        ai.billing.clone(),
    )
    .with_server_products(server_products)
    .with_try_again_counters(parts.datastores.atomic_cache())
    .with_dashboard_url(parts.dashboard_url())
    .with_task_locks(ou_cache::redis_semaphore::Semaphore::from_backend(
        parts.datastores.cache.as_deref(),
    ))
    .with_connection_tokens_kept_off_global_runners(keeps_connection_tokens_off_global_runners(
        parts.env,
    ))
    // A repository's branches and files are read from its Git server: GitHub as the GitHub
    // App, every other through its connection and the egress guard.
    .with_code_hosts(code_hosts(parts));
    if let Some(github_app) = github_app(parts.env) {
        code_state = code_state.with_github_app(Arc::new(github_app));
    }
    // A pull request asked for from a step of a fix is said on its incident's or alert's feed
    // and channels, linking to its task, in the name the installation goes by.
    code_state =
        code_state.with_workspace_messaging(Arc::new(parts.database.workspace_messaging()));
    if let Some(product_name) = parts.product_name() {
        code_state = code_state.with_product_name(product_name);
    }
    // Fix with AI on an exception finding starts the exception's own AI task, as its page
    // starts it (#15135).
    let exception_fixes = ou_ai::code_fix::exception_fix::ExceptionFixes::new(
        parts.database.service(),
        parts.datastores.postgres.clone(),
        Arc::clone(&ai.ai_service) as Arc<dyn ou_ai::ProjectLlm>,
        Arc::clone(readiness),
    );
    // A regressed fix's second round is told the occurrences of its exception since its
    // deploy (#14464). A person asks for a pull request's production review, by its number or
    // again, on the queue the review jobs carry out.
    code_state = code_state
        .with_live(live.clone())
        // The traces and logs a person adds to a request, as their own pages show them.
        .with_telemetry(telemetry)
        .with_exception_fixes(exception_fixes)
        .with_clickhouse(parts.datastores.clickhouse.clone())
        .with_production_reviews(crate::production_reviews::ask(
            parts.env,
            parts.datastores,
            parts.database,
        ))
        // An outside pull request registered to be followed is read on its host first, as
        // Node's `LinkedPullRequestReader` reads it (#14464).
        .with_linked_pull_requests(Arc::new(crate::database::linked_pull_request_reader(
            parts.env,
            &parts.database.service(),
        )));
    Arc::new(code_state)
}

/// What the AI pipelines' routes ask about beside the shared parts.
struct AiPipelineChecks {
    products: ServerProducts,
    block_private: bool,
    suggested_fixes: ou_ai::code_fix::suggested_fixes::SuggestedFixes,
}

/// The AI pipelines' state: Ask AI, the investigations, the insights and the fixes, on
/// PostgreSQL (`PgAiPipelinesStore`), through the project's AI.
fn build_ai_pipeline_state(
    context: &Context<'_>,
    shared: &SharedWiring,
    checks: AiPipelineChecks,
) -> Arc<ou_ai::AiState> {
    let AiPipelineChecks {
        products,
        block_private,
        suggested_fixes,
    } = checks;
    let ai_core = shared.ai.clone();
    let parts = WiringParts::of(context);
    let default_provider = ou_ai::LLMProviderConfig {
        llm_type: ou_ai::LlmType::OpenAI,
        api_key: None,
        base_url: None,
        model_name: None,
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let pipeline_billing = Arc::new(ou_ai::AIBillingService::new(
        context.datastores.distributed_lock(),
        Arc::new(ou_ai::LiveAiBillingCharger::new(ai_core.billing.clone())),
    ));
    let pipeline_store: Arc<dyn ou_ai::AiPipelineStore> = Arc::new(
        ou_ai::PgAiPipelinesStore::with_service(
            context.datastores.postgres.clone(),
            context.database.service(),
        )
        .with_encryption_keys(
            keys::encryption_secret(context.env),
            context.env.previous_encryption_secret(),
        )
        .with_live(shared.live.clone()),
    );
    let log_store = ai_core.store.clone() as Arc<dyn ou_ai::store::AiLogStore>;
    let external_mcp = external_mcp_access(context.env, context.datastores, context.database);
    let mut state_builder = ou_ai::AiState::with_pipeline_store(
        default_provider,
        pipeline_billing,
        ai_core.llm,
        pipeline_store,
    )
    .with_auth_resolver(parts.resolver())
    // Every model call of the pipelines through the project's AI service (#14462, #14466).
    .with_project_llm(Arc::clone(&ai_core.ai_service) as Arc<dyn ou_ai::ProjectLlm>)
    .with_llm_provider_store(ai_core.store.clone() as Arc<dyn ou_ai::store::LlmProviderStore>)
    .with_block_private_addresses(block_private)
    // Testing a provider the project added is held back from a trial without a card.
    .with_trial_gate(context.database.trial_gate())
    // A coding agent is told what OneUptime remembers of the repository it works in, from the
    // lessons kept in the shared cache (#14464).
    .with_lesson_store(ou_ai::code_fix::lessons::store::LessonStore::new(
        context.datastores.cache_backend(),
    ))
    .with_log_store(log_store)
    .with_notifier(ai_core.notifier)
    .with_dashboard_url(ai_core.dashboard_url)
    .with_workspace_messaging(Arc::new(context.database.workspace_messaging()))
    // What the project's plan holds Ask AI's setup actions to before their card is shown, as
    // a create of a monitor or a status page asks it on OneUptime Cloud (#15375).
    .with_plan_limits(ou_ai::setup_actions::plan_limits::PlanLimits {
        pay_as_you_go: context.database.pay_as_you_go(),
        free_plan_active_monitors: usize::try_from(ou_config::free_plan_active_monitor_limit(
            context.env,
            &mut Vec::new(),
        ))
        .unwrap_or(usize::MAX),
        free_plan_status_pages: ou_config::FreePlanLimits::from_env(context.env, &mut Vec::new())
            .status_pages,
    })
    .with_live_billing(
        ai_core.billing,
        ai_core.store as Arc<dyn ou_ai::store::ProjectAiStore>,
    )
    .with_first_responder_hold_releaser(Arc::new(DomainAiFirstResponderHoldReleaser {
        pool: context.datastores.postgres.clone(),
        run_feed: context.database.on_call_run_feed(),
    }))
    .with_run_feed(context.database.on_call_run_feed())
    // Test connection and Ask AI reach the projects' own MCP servers, directly or through
    // their Runners (#14466).
    .with_external_mcp_servers(external_mcp.store, external_mcp.settings)
    // Test connection of an AI provider account asks its admin API through the egress guard
    // (#14466).
    .with_llm_connector_transport(ou_ai::llm_connections::guarded_transport(
        block_private,
        &context.env.app_version(),
    ))
    // Code fixes' merge and pull requests on GitLab, Forgejo and Gitea are opened through
    // each repository's connection, its server reached through the egress guard. A Runner
    // too old for a repository is told to update to the release this server runs.
    .with_code_hosts(
        ou_ai::code_fix::pull_request_opener::CodeHosts::guarded(
            context.database.service(),
            block_private,
        )
        .with_server_version(Some(
            context
                .env
                .get_non_empty("APP_VERSION")
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string()),
        )),
    )
    // Ask AI's routes and the investigation card's buttons refuse while their product is
    // switched off on this server (Admin Dashboard > Settings > Products), as Node's
    // `ServerProductRoutes` refuse them (#14462).
    .with_server_products(products)
    .with_suggested_fixes(suggested_fixes)
    .with_code_tasks(Arc::clone(&shared.code_tasks))
    // Global Runners stay out of repositories reached with their connection's own token on
    // OneUptime Cloud, and wherever GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY says so.
    .with_connection_tokens_kept_off_global_runners(keeps_connection_tokens_off_global_runners(
        context.env,
    ))
    // The different wrong keys each client sends for an AI agent or a Runner on the code-fix
    // routes, counted in Valkey with the Runner routes' count.
    .with_wrong_component_keys(
        Arc::new(WrongComponentKeyLimit::new(
            Arc::new(CacheRateLimitStore::new(context.datastores.app_cache())),
            context.signing_key.active_key(),
        )),
        ClientIpResolver::from_env(context.env),
    )
    // Each person's reads of an AI fix's round and presses of Try again, counted in Valkey
    // with Code's Try again.
    .with_remediation_round_counters(context.datastores.atomic_cache())
    .with_enterprise_features(context.database.enterprise_features())
    .with_remediation_locks(ou_cache::redis_semaphore::Semaphore::from_backend(
        context.datastores.cache.as_deref(),
    ));
    if let Some(ch_client) = ai_clickhouse_query_client(context.env, &context.datastores.clickhouse)
    {
        state_builder = state_builder.with_clickhouse_client(ch_client);
    }
    // The closed-loop events OneUptime AI emits reach the coding agents subscribed to
    // `/mcp/events` and `/mcp/webhooks` (#14408).
    if let Some(broadcaster) = context.mcp_broadcaster {
        state_builder = state_builder.with_closed_loop_publisher(Arc::new(
            crate::ai_events::McpClosedLoopEventPublisher::new(Arc::clone(broadcaster)),
        ));
    }
    // Code fixes' pull requests are opened, and AI reviews posted, as the OneUptime GitHub
    // App; with none configured, both are refused, saying so.
    if let Some(app) = github_app(context.env) {
        state_builder = state_builder.with_github_app(Arc::new(app));
    }
    // The pull request a task asked from a step of an AI fix opens is linked on the fix's
    // incident's or alert's feed and channels, in the name the installation goes by.
    let product_name = parts.product_name();
    if let Some(name) = product_name.as_ref() {
        state_builder = state_builder.with_product_name(Arc::clone(name));
    }
    // One that fixes Data Security issues is said on the timeline of each of them.
    let pull_request_listeners: Vec<Arc<dyn PullRequestOpened>> = vec![
        Arc::new(FixPullRequestNotes::new(
            context.datastores.postgres.clone(),
            context.database.service(),
            Arc::new(context.database.workspace_messaging()),
            product_name,
        )),
        Arc::new(IssuePullRequestNotes::new(
            context.datastores.postgres.clone(),
            context.database.service(),
        )),
    ];
    state_builder = state_builder
        .with_code_commits(Arc::clone(&shared.code_commits))
        .with_pull_request_opened(Arc::new(pull_request_listeners))
        // A citation's telemetry loaded again for someone who may read only some resources' is read
        // from those alone, as the analytics routes work them out (#14462).
        .with_telemetry_read_scopes(Arc::new(ou_analytics_api::read_scope::ReadScopes::new(
            Arc::new(PgResourceScopeStore::new(
                context.datastores.postgres.clone(),
            )),
        )))
        // The code agent's production telemetry tools resolve which services a repository
        // serves with the app's repository readers and read audience (#14464).
        .with_telemetry_scope(Arc::new(
            ou_ai::code_fix::telemetry_scope::TelemetryScope::new(
                context.database.service(),
                context.datastores.postgres.clone(),
            )
            .with_readers(shared.repository_readers.clone()),
        ));
    Arc::new(state_builder)
}

/// The AI routes, Code's among them, on the shared parts.
pub(super) fn ai(context: &Context<'_>, builder: &mut Builder, shared: &SharedWiring) {
    let feature_set = Some(FeatureSet::BaseApi);
    let resolver = WiringParts::of(context).resolver();
    let (ai_core, code_state) = (&shared.ai, &shared.code_tasks);
    let state = ou_ai::api::AiApiState::new(
        Arc::clone(&resolver),
        ai_core.store.clone(),
        ai_core.store.clone(),
        ai_core.usage.clone(),
        ai_core.billing.clone(),
    );
    builder.mount(
        feature_set,
        AI_ROUTER,
        Router::new().nest("/api", ou_ai::build_router(Arc::new(state))),
    );
    // The fix pull request of an investigation, from the record's AI card: Code's gate,
    // repositories and runs, its repository resolved as a fix's is.
    let suggested_fixes = ou_ai::code_fix::suggested_fixes::SuggestedFixes::new(
        Arc::clone(code_state),
        Arc::clone(&shared.code_fix_readiness),
    );
    // What OneUptime AI learned about a service, on its page, read with the viewer's own
    // permissions (#14411).
    let service_knowledge = ou_ai::service_knowledge::build_service_knowledge_router(Arc::new(
        ou_ai::service_knowledge::ServiceKnowledgeState::new(
            Arc::clone(&resolver),
            context.database.service(),
            context.datastores.postgres.clone(),
        ),
    ));
    builder.mount(
        feature_set,
        CODE_TASK_ROUTER,
        Router::new().nest(
            "/api",
            ou_ai::code_task::build_code_task_router(Arc::clone(code_state))
                .merge(build_ai_readiness_router(
                    Arc::clone(&resolver),
                    Arc::clone(&shared.code_fix_readiness),
                ))
                .merge(service_knowledge),
        ),
    );
    // GitLab, Forgejo, Gitea and Git servers a person names are reached through the egress
    // guard.
    let mut warnings = Vec::new();
    let billing_enabled = crate::billing_enabled(context.env);
    let block_private = code_hosts_block_private_addresses(context.env, &mut warnings);
    let products = ou_db_pg::server_products::ServerProducts::from_env(
        context.database.service(),
        context.env,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let connection_state = ou_ai::code_connect::CodeConnectionApiState::guarded(
        resolver,
        context.database.service(),
        block_private,
        products.clone(),
        billing_enabled,
    );
    builder.mount(
        feature_set,
        CODE_CONNECTION_ROUTER,
        Router::new().nest(
            "/api",
            ou_ai::code_connect::build_code_connection_router(Arc::new(connection_state)),
        ),
    );
    let pipeline_state = build_ai_pipeline_state(
        context,
        shared,
        AiPipelineChecks {
            products,
            block_private,
            suggested_fixes,
        },
    );
    let pipeline_wiring = vec![(
        "counts_wrong_agent_keys_together",
        pipeline_state.counts_wrong_agent_keys_together(),
    )];
    // The approval inbox, each kind of approval decided through its own engine (#14411).
    let inbox_parts = approval_inbox_parts(context, shared);
    let products = inbox_parts.products.clone();
    let approvals = Arc::new(crate::approval_inbox::approval_inbox_state(
        Arc::clone(&pipeline_state),
        inbox_parts,
    ));
    let approval_inbox =
        ou_ai::unified_approval::build_unified_approval_router(Arc::clone(&approvals));
    // The closed loop's overview on AI Insights, its approvals the inbox's own (#14411).
    let closed_loop = ou_ai::closed_loop::build_closed_loop_router(Arc::new(
        ou_ai::closed_loop::ClosedLoopState::new(
            Arc::clone(&pipeline_state),
            approvals,
            Arc::clone(code_state),
            context.database.service(),
            context.datastores.cache_backend(),
        )
        .with_server_products(products),
    ));
    // How the project's Ask AI answers were rated (#14462).
    let ask_ai_ratings = ou_ai::ask_ai_ratings::build_ask_ai_ratings_router(Arc::new(
        ou_ai::ask_ai_ratings::AskAiRatingsState::new(
            Arc::clone(&pipeline_state),
            context.datastores.postgres.clone(),
        ),
    ));
    builder.mount(
        feature_set,
        AI_PIPELINES_ROUTER,
        ou_ai::build_app_pipelines_router(pipeline_state)
            .merge(approval_inbox)
            .merge(ask_ai_ratings)
            .merge(closed_loop),
    );
    builder.wired(AI_PIPELINES_ROUTER, pipeline_wiring);
    if !ai_core.has_charger {
        builder.lacks(
            feature_set,
            "AI credits charged to a payment method (POST /api/ai/recharge, Auto Recharge)",
            AI_CHARGES_LACK,
        );
    }
}

/// What the approval inbox reads and decides with: the runbook engine on the runbook store,
/// queuing a run to go on as the runbook routes do, the workflow engine on the approval
/// requests the workflow routes keep, and the products switched off on this server.
fn approval_inbox_parts(
    context: &Context<'_>,
    shared: &SharedWiring,
) -> crate::approval_inbox::ApprovalInboxParts {
    let runbook_store = runbook_store(context.env, context.datastores);
    let runbook = PgRunbookServerState::with_store(
        Arc::clone(&runbook_store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "runbook:",
        context.datastores.cache_backend(),
    );
    let mut warnings = Vec::new();
    let products = ou_db_pg::server_products::ServerProducts::from_env(
        context.database.service(),
        context.env,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    crate::approval_inbox::ApprovalInboxParts {
        service: context.database.service(),
        pool: context.datastores.postgres.clone(),
        runbook_store,
        runbook_engine: runbook.engine(),
        workflow_engine: crate::workflow::engine(
            WiringParts::of(context),
            Arc::clone(&shared.ai.ai_service),
        ),
        public_note_asks: shared.incidents.public_note_asks().clone(),
        products,
        workspace_messaging: Arc::new(context.database.workspace_messaging()),
        dashboard_url: Some(context.config.base_url().to_owned()),
        product_name: WiringParts::of(context).product_name(),
    }
}

/// What the projects' own MCP servers are reached with (#14466): their sign-ins decrypted with
/// this deployment's key, under its timeouts and its rules for outgoing requests.
pub fn external_mcp_access(
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
) -> ExternalMcpAccess {
    let mut warnings = Vec::new();
    let settings = ExternalMcpSettings::from_env(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    ExternalMcpAccess {
        store: Arc::new(PgExternalMcpServerStore::new(
            datastores.postgres.clone(),
            database.service(),
            keys::encryption_secret(env),
            env.previous_encryption_secret(),
        )),
        settings,
    }
}

/// Builds the live HTTP ClickHouse query client used by AI toolbox queries
/// (`query_logs`, `query_metrics`, `query_traces`, `query_exceptions`, `query_feature_flag_impact`,
/// `#14463` Finding 3, `#15566`).
pub(crate) fn ai_clickhouse_query_client(
    env: &EnvSource,
    native: &ou_db_ch::ClickHouseClient,
) -> Option<Arc<dyn ou_ai::ClickHouseQueryClient>> {
    let ch = DatastoreConfig::from_env(env).clickhouse;
    let active_database = native.database();
    let database = if active_database.trim().is_empty() {
        ch.database.as_str()
    } else {
        active_database
    };
    match ou_ai::HttpClickHouseQueryClient::new(&ch.url, &ch.username, &ch.password, database) {
        Ok(client) => Some(Arc::new(client.with_native_client(native.clone()))),
        Err(err) => {
            tracing::warn!(
                error = %err,
                "AI ClickHouse query client could not be constructed from CLICKHOUSE_* settings"
            );
            None
        }
    }
}

/// OneUptime AI's read-only tools for the chat apps and for the workflows' AI steps. Each reads as
/// whoever it answers: the caller asks them [`for_viewer`](ou_ai::ObservabilityToolExecutor).
pub(crate) fn read_only_ai_tools(
    parts: WiringParts<'_>,
) -> Arc<dyn ou_ai::ObservabilityToolExecutor> {
    let postgres = &parts.datastores.postgres;
    Arc::new(
        ou_ai::ProjectScopedToolExecutor::new(
            postgres.clone(),
            ai_clickhouse_query_client(parts.env, &parts.datastores.clickhouse),
        )
        .with_telemetry_read_scopes(Arc::new(
            ou_analytics_api::read_scope::ReadScopes::new(Arc::new(PgResourceScopeStore::new(
                postgres.clone(),
            ))),
        )),
    )
}

/// Releases AI first-responder holds in PostgreSQL when a responder clicks
/// "Page now" (`POST /ai-first-responder/page-now`, `#14463` Finding 6),
/// setting `aiHoldOutcome = 'Page now pressed'`, scheduling immediate paging,
/// and posting an incident/alert feed entry.
struct DomainAiFirstResponderHoldReleaser {
    pool: sqlx::PgPool,
    run_feed: OnCallRunFeedRelay,
}

#[async_trait::async_trait]
impl ou_ai::pipelines::AiFirstResponderHoldReleaser for DomainAiFirstResponderHoldReleaser {
    async fn release_holds(
        &self,
        project_id: &str,
        is_alert: bool,
        record_id: &str,
        reason: &str,
    ) -> Result<u64, ou_ai::AiError> {
        let project_uuid = uuid::Uuid::parse_str(project_id)
            .map_err(|_| ou_ai::AiError::BadData(format!("Invalid projectId '{project_id}'")))?;
        let record_uuid = uuid::Uuid::parse_str(record_id)
            .map_err(|_| ou_ai::AiError::BadData(format!("Invalid recordId '{record_id}'")))?;
        let trimmed = reason.trim();
        let effective_reason = if trimmed.is_empty() {
            "Page now pressed"
        } else {
            trimmed
        };
        ou_ai::release_first_responder_holds_in_pg_with_feed(
            &self.pool,
            project_uuid,
            is_alert,
            record_uuid,
            effective_reason,
            chrono::Utc::now(),
            Some(&self.run_feed),
        )
        .await
        .map_err(ou_ai::AiError::Internal)
    }
}

/// What reads the telemetry in ClickHouse, its aggregates cached in Valkey (HA mode) or
/// `LocalCacheBackend` (single-node mode) via `SnappedWindowCache`, for the callers `resolver`
/// tells apart.
/// Bridges `ou-analytics-api` row creates into the shared `ou-realtime` model-event emitter
/// so ClickHouse models with `enableRealtimeEventsOn.create` (`ExceptionItemV3`) deliver live
/// events to dashboard subscribers (#14120).
#[derive(Debug)]
struct RealtimeAnalyticsEmitterAdapter(Arc<ou_realtime::RealtimeModelEventEmitter>);

impl AnalyticsRealtimeEmitter for RealtimeAnalyticsEmitterAdapter {
    fn emit_create(&self, table: &str, tenant_id: &str, record_id: &str, owner_id: Option<&str>) {
        self.0
            .emit_analytics_create(table, tenant_id, record_id, owner_id);
    }
}

/// What the analytics API reads and writes with, telling callers apart with `resolver`.
pub(super) fn analytics_state(
    parts: WiringParts<'_>,
    resolver: Arc<dyn AuthResolver>,
) -> Arc<AnalyticsApiState> {
    let scopes = PgResourceScopeStore::new(parts.datastores.postgres.clone());
    let callers = AuthenticatedCallers::new(resolver, Arc::new(scopes));
    // Each project's Prometheus- and Loki-compatible queries a minute, counted in Valkey,
    // which every server shares (`COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE`).
    let mut warnings = Vec::new();
    let query_limit = CompatibleQueryRateLimit::from_env(
        Arc::new(CacheRateLimitStore::new(parts.datastores.app_cache())),
        parts.env,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let realtime_emitter = parts.database.realtime_model_emitter().map(|emitter| {
        Arc::new(RealtimeAnalyticsEmitterAdapter(emitter)) as Arc<dyn AnalyticsRealtimeEmitter>
    });
    Arc::new(
        AnalyticsApiState::new(parts.datastores.clickhouse.clone(), Arc::new(callers))
            .with_cache(SnappedWindowCache::new(parts.datastores.cache_backend()))
            .with_pg_pool(parts.datastores.postgres.clone())
            .with_encryption_secret(keys::encryption_secret(parts.env))
            .with_previous_encryption_secret(parts.env.previous_encryption_secret())
            .with_compatible_query_limit(Arc::new(query_limit))
            // Where a merge of exceptions is recorded for the person who asked (Node's
            // `TelemetryExceptionMerge.recordInAuditLog`).
            .with_audit_log(crate::enterprise::audit_log_recorder(
                parts.edition.module(),
                parts.datastores,
            ))
            .with_realtime_emitter(realtime_emitter)
            // The switches that the records in PostgreSQL ask too.
            .with_server_products(parts.database.service().server_products().cloned()),
    )
}

/// The traces, logs and profiles the analytics API answers with, for whoever OneUptime AI reads
/// them for: the person who asked, or OneUptime itself in a job.
pub(super) fn telemetry_reads(
    analytics: Arc<AnalyticsApiState>,
) -> Arc<dyn ou_ai::code_task::telemetry::TelemetryReads> {
    Arc::new(crate::code_task_telemetry::AnalyticsTelemetryReads::new(
        analytics,
    ))
}

/// The ClickHouse models' API. Under /api, where Node's BaseAPI mounts TelemetryAPI, the
/// analytics models, PrometheusAPI and LokiAPI.
pub(super) fn analytics(
    context: &Context<'_>,
    builder: &mut Builder,
    resolver: Arc<dyn AuthResolver>,
    exception_ai: ExceptionAi,
) {
    let feature_set = Some(FeatureSet::BaseApi);
    let state = analytics_state(WiringParts::of(context), resolver);
    let wiring = vec![
        (
            "limits_compatible_queries",
            state.compatible_query_limit().is_some(),
        ),
        (
            "refuses_writes_while_a_product_is_off",
            state.knows_what_is_switched_off(),
        ),
    ];
    let mut warnings = Vec::new();
    let products = ServerProducts::from_env(context.database.service(), context.env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let fixes = ou_ai::code_fix::exception_fix::ExceptionFixes::new(
        context.database.service(),
        context.datastores.postgres.clone(),
        Arc::clone(&exception_ai.llm),
        Arc::clone(&exception_ai.readiness),
    );
    let exception_ai = TelemetryExceptionAiState::new(
        Arc::clone(&state),
        context.database.service(),
        exception_ai.llm,
        products,
        exception_ai.readiness,
    )
    .with_fixes(fixes);
    let router = analytics_router(state).merge(build_telemetry_exception_ai_router(exception_ai));
    builder.mount(
        feature_set,
        ANALYTICS_ROUTER,
        Router::new().nest("/api", router),
    );
    builder.wired(ANALYTICS_ROUTER, wiring);
}

/// The cost report routes' name in the report.
const CLOUD_COST_REPORT_ROUTER: &str = "ou_domain_core::cloud_cost_reports::routes (a cost report's preview and the copy a person sends themselves; under /api) on ClickHouse, the mail service and ServerProducts, telling callers apart with the shared PgAuthResolver";

/// `CloudCostReportAPI`'s preview and copy: a report's figures read from ClickHouse as the
/// person asking may read them, and emailed to them.
pub(super) fn cloud_cost_reports(
    context: &Context<'_>,
    builder: &mut Builder,
    resolver: Arc<dyn AuthResolver>,
) {
    // The products' warnings are said where the incidents' routes read them.
    let mut warnings = Vec::new();
    let products = ServerProducts::from_env(context.database.service(), context.env, &mut warnings);
    let state = Arc::new(ReportRoutesState {
        auth: resolver,
        reader: ReportReader::new(
            context.datastores.postgres.clone(),
            context.datastores.clickhouse.clone(),
            format!("{}/dashboard", context.config.base_url()),
        ),
        mail: Arc::new(crate::mail::mail_service(
            context.config,
            context.env,
            context.database,
            Some(context.datastores.cache_backend()),
        )),
        products: Arc::new(products),
    });
    builder.mount(
        Some(FeatureSet::BaseApi),
        CLOUD_COST_REPORT_ROUTER,
        Router::new().nest("/api", cloud_cost_report_routes(state)),
    );
}

const CLOUD_BUDGET_ROUTER: &str = "ou_domain_core::cloud_budgets::routes (a budget's spend month by month and a scope's forecast; under /api) on ClickHouse and ServerProducts, telling callers apart with the shared PgAuthResolver";

/// `CloudBudgetAPI`'s spend and forecast: a budget's figures and a scope's forecast, read from
/// ClickHouse as the person asking may read them.
pub(super) fn cloud_budgets(
    context: &Context<'_>,
    builder: &mut Builder,
    resolver: Arc<dyn AuthResolver>,
) {
    // The products' warnings are said where the incidents' routes read them.
    let mut warnings = Vec::new();
    let products = ServerProducts::from_env(context.database.service(), context.env, &mut warnings);
    let state = Arc::new(BudgetRoutesState {
        auth: resolver,
        pool: context.datastores.postgres.clone(),
        clickhouse: Some(context.datastores.clickhouse.clone()),
        products: Arc::new(products),
    });
    builder.mount(
        Some(FeatureSet::BaseApi),
        CLOUD_BUDGET_ROUTER,
        Router::new().nest("/api", cloud_budget_routes(state)),
    );
}

const CLOUD_COST_GROUP_ROUTER: &str = "ou_domain_core::cloud_cost_groups::routes (the groups of a cost view made per tag value or owner team, made now; under /api) on PgService, ClickHouse and ServerProducts, telling callers apart with the shared PgAuthResolver";

/// `CloudCostViewAPI`'s make-groups: the groups a view is missing, made now rather than at the
/// hourly job, from the costs in ClickHouse and written with the records' hooks. What a view
/// allocates is the analytics API's.
pub(super) fn cloud_cost_groups(
    context: &Context<'_>,
    builder: &mut Builder,
    resolver: Arc<dyn AuthResolver>,
) {
    // The products' warnings are said where the incidents' routes read them.
    let mut warnings = Vec::new();
    let products = ServerProducts::from_env(context.database.service(), context.env, &mut warnings);
    let state = Arc::new(CostGroupRoutesState {
        auth: resolver,
        service: context.database.service(),
        pool: context.datastores.postgres.clone(),
        clickhouse: Some(context.datastores.clickhouse.clone()),
        products: Arc::new(products),
    });
    builder.mount(
        Some(FeatureSet::BaseApi),
        CLOUD_COST_GROUP_ROUTER,
        Router::new().nest("/api", cloud_cost_group_routes(state)),
    );
}

/// The required tags' coverage route's name in the report.
const CLOUD_TAG_ROUTER: &str = "ou_domain_core::cloud_tags::routes (how much of the clouds' spend and resources carry their required tags; under /api) on PostgreSQL and ClickHouse, telling callers apart with the shared PgAuthResolver";

/// `CloudRequiredTagAPI`'s coverage read: the accounts' spend and resources that carry their
/// required tags, read as the caller may read the accounts and the resources.
pub(super) fn cloud_tags(
    context: &Context<'_>,
    builder: &mut Builder,
    resolver: Arc<dyn AuthResolver>,
) {
    let state = Arc::new(CoverageRoutesState {
        auth: resolver,
        pool: context.datastores.postgres.clone(),
        service: context.database.service(),
        clickhouse: Some(context.datastores.clickhouse.clone()),
    });
    builder.mount(
        Some(FeatureSet::BaseApi),
        CLOUD_TAG_ROUTER,
        Router::new().nest("/api", cloud_tag_routes(state)),
    );
}

/// The MCP router's name in the report.
const MCP_ROUTER: &str = "ou_mcp::build_router (/mcp, /mcp/events, /mcp/webhooks, /mcp/tools, /mcp/health and OAuth 2.1 discovery/consent/token routes) on PgMcpBackend, PgApiKeyVerifier, PgLiveAccessChecker, PgProjectDirectory, PgMcpOAuthStore, PgMcpAuditStore and McpRateLimiter";

pub(super) fn mcp(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::Mcp);
    let env = context.env;
    let pool = context.datastores.postgres.clone();
    let resolver: Arc<dyn AuthResolver> = context.auth.clone();
    let mut warnings = Vec::new();
    let mut oauth_config = McpOAuthConfig::new(
        &context.config.http_protocol,
        &context.config.host,
        context.signing_key.active_key(),
    );
    oauth_config.disabled = env.parse_switch("DISABLE_MCP_OAUTH", false, false, &mut warnings);
    oauth_config.cimd_enabled = !env.parse_switch(
        "DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS",
        false,
        false,
        &mut warnings,
    );
    let write_policy = WritePolicy {
        read_only: env.parse_switch("MCP_READ_ONLY", false, false, &mut warnings),
        allow_destructive: env.parse_switch("MCP_ALLOW_DESTRUCTIVE", true, false, &mut warnings),
    };
    let server_products = ServerProducts::from_env(context.database.service(), env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let limits: Arc<dyn RateLimitStore> =
        Arc::new(CacheRateLimitStore::new(context.datastores.app_cache()));
    let rate_limiter = Arc::new(McpRateLimiter::with_store(
        limits,
        McpOAuthRateLimitConfig::from_env(env),
    ));
    let oauth = Arc::new(McpOAuthServer::with_store(
        oauth_config,
        Arc::new(CimdResolver::new()),
        Arc::new(PgLiveAccessChecker::new(
            pool.clone(),
            Arc::clone(&resolver),
        )),
        rate_limiter,
        Arc::new(PgMcpOAuthStore::new(pool.clone())),
    ));
    let mut backend =
        PgMcpBackend::with_auth_resolver(context.database.service(), Arc::clone(&resolver))
            .with_api_client(Arc::new(builder.app.clone()))
            // What the tools link what they read or recorded to (`DashboardClientUrl`).
            .with_dashboard_base_url(format!("{}/dashboard", context.config.base_url()))
            // A tool of a product switched off on this server is refused.
            .with_server_products(server_products)
            // What is normal for a metric is read where no route answers it.
            .with_analytics(analytics_state(
                WiringParts::of(context),
                Arc::clone(&resolver),
            ));
    // start_code_task asks AI in Code as Code's own routes do, and get_ai_outcomes reads AI
    // Results as its routes do.
    let shared = builder.shared(context);
    backend = backend
        .with_code_tasks(Arc::clone(&shared.code_tasks))
        .with_ai_outcomes(Arc::new(crate::incidents::DomainAiOutcomes(Arc::clone(
            &shared.incidents.state,
        ))));
    // trigger_workflow starts a run by hand as Run Workflow does, on the workflow tables and
    // queue the workflow routes write.
    backend =
        backend.with_workflow_runs(Arc::new(crate::workflow::McpWorkflowRunsOnTheQueue::new(
            context.datastores,
            context.database,
            context.env,
            Arc::clone(&resolver),
        )));
    // get_change_details reads what a deploy shipped from its repository's host: GitHub's
    // through the App, any other's through its connection, as the code tools reach them.
    backend = backend.with_code_commits(Arc::clone(&shared.code_commits));
    // search_code and read_code_file read a repository's files as Code's pages do.
    backend = backend.with_code_readers(Arc::new(shared.repository_readers.clone()));
    // search_docs and read_docs read the docs /docs serves; without them, they say so.
    match McpDocs::from_app_files(&context.files.app()) {
        Some(docs) => backend = backend.with_docs_reader(Arc::new(docs)),
        None => tracing::warn!(
            nav = DOCS_NAV_FILE,
            "the MCP server's search_docs and read_docs have no docs to read: the image has no docs nav"
        ),
    }
    let mut state = McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        write_policy,
        Arc::new(backend),
        Arc::new(PgApiKeyVerifier::new(Arc::clone(&resolver))),
    )
    .with_app_version(env.get("APP_VERSION"))
    .with_request_body_limit(RequestBodyLimit::ordinary_from_env(env))
    .with_trusted_proxy_hops(ClientIpResolver::from_env(env).trusted_proxy_hops)
    // A blocked project may neither subscribe to events nor manage agent webhooks (#14408).
    .with_project_event_guard(Arc::new(PgProjectEventAccessGuard::new(Arc::clone(
        &resolver,
    ))))
    .with_consent_auth(resolver)
    .with_project_directory(Arc::new(PgProjectDirectory::new(pool.clone())))
    .with_audit_store(Arc::new(PgMcpAuditStore::new(pool)));
    if let Some(broadcaster) = context.mcp_broadcaster {
        state = state.with_event_broadcaster(Arc::clone(broadcaster));
    }
    builder.mount(
        feature_set,
        MCP_ROUTER,
        ou_mcp::build_router(Arc::new(state)),
    );
}
