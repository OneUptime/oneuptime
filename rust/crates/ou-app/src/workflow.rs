//! Workflow engine and HTTP API (`/workflow/*` and `/api/huntress/webhook/{secretkey}`),
//! built on PostgreSQL (`PgWorkflowStore`, `PgWorkflowQueue`, `PgBaseModelStore`),
//! Valkey in HA mode (`ValkeyApprovalStorage`) or shared PostgreSQL storage
//! (`PgApprovalStorage`) in zero-Valkey mode, live outbound & domain integrations
//! (`LiveIntegrationBackend`, `ou-ai`, `ou-runbook`, On-Call paging, ClickHouse health
//! verification), and the shared `PgAuthResolver`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::service::ProjectLlm;
use ou_ai::AiService;
use ou_base_api::AuthResolver;
use ou_cache::redis_semaphore::Semaphore;
use ou_config::{should_block_private_addresses, EnvSource};
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_domain_incidents::policy_runs::jobs::paging_engine;
use ou_http_kit::{SsrfPolicy, TrustRoots};
use ou_jobs::PgJobQueue;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_runbook::{
    move_approvals_before_their_steps, read_runbook_steps, PgRunbookQueueDispatcher,
    QueuedRunbookJob, RunbookQueueDispatcher, RunbookStep,
};
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use ou_workers::ExecutorDeps;
use ou_workflow::oauth2_token::{
    outbound_user_agent, PgOAuth2TokenRefresher, PinnedTokenTransport,
};
use ou_workflow::{
    ApprovalStorage, ApprovalStore, BaseModelStore, CohortMetrics, IrcTlsConnector,
    LiveIntegrationBackend, MonitorObservation, PgApprovalStorage, PgBaseModelStore,
    PgWorkflowQueue, PgWorkflowStore, ProductionHealthQuery, ProductionHealthReader,
    ProductionHealthSnapshot, RunbookStartBackend, RunbookStartRequest, RunbookStartResult,
    RustlsIrcTlsConnector, SloObservation, ValkeyApprovalStorage, WorkflowEngine,
    WorkflowEngineConfig, WorkflowEngineParts, WorkflowError, WorkflowQueue, WorkflowState,
    WorkflowStore,
};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::features::{Context, WiredParts, WiringParts};

mod ai_text;
mod on_call_page;
#[cfg(test)]
mod test_support;

use ai_text::PgWorkflowAiBackend;
use on_call_page::PgWorkflowOnCallPageBackend;

/// Production workflow engine and backing PostgreSQL stores.
#[derive(Debug)]
struct WorkflowParts {
    engine: Arc<WorkflowEngine>,
    store: Arc<dyn WorkflowStore>,
    queue: Arc<dyn WorkflowQueue>,
    model_store: Arc<dyn BaseModelStore>,
}

/// Where a step may connect that names a mail, an IRC or a Zabbix server, or a token URL, as
/// Node's `DataSourceEgressGuard` has it: private addresses too, unless the installation blocks
/// them for everyone (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, `BILLING_ENABLED`). Where it does,
/// a refusal does not say what became of a host name either. Loopback, link-local and cloud
/// metadata addresses are never allowed.
fn build_smtp_ssrf_policy(env: &EnvSource) -> SsrfPolicy {
    let is_billed = crate::billing_enabled(env);
    let blocks_private = should_block_private_addresses(env, is_billed, &mut Vec::new());
    SsrfPolicy {
        allow_private_networks: !blocks_private,
        opaque_errors: blocks_private,
        ..SsrfPolicy::default()
    }
}

fn build_irc_tls_connector(env: &EnvSource) -> Option<Arc<dyn IrcTlsConnector>> {
    let roots = match env.get_non_empty("NODE_EXTRA_CA_CERTS") {
        Some(path) => {
            let (roots, warning) = TrustRoots::web_pki_and(Some(Path::new(&path)));
            if let Some(warning) = warning {
                tracing::warn!("{warning}");
            }
            roots
        }
        None => TrustRoots::of_process(),
    };
    match RustlsIrcTlsConnector::with_roots(&roots) {
        Ok(connector) => Some(Arc::new(connector)),
        Err(err) => {
            tracing::error!("Failed to initialize IRC TLS connector: {err}");
            None
        }
    }
}

/// The engine and its stores, the same for the routes, the approval inbox and the background
/// jobs, on whichever role runs them: a step does the same wherever its run is picked up.
fn build_parts(parts: WiringParts<'_>, ai_service: Arc<AiService>) -> WorkflowParts {
    let WiringParts {
        config,
        env,
        datastores,
        database,
        edition,
        ..
    } = parts;
    let pool = datastores.postgres.clone();
    let db_config = database.config();
    let quota_cache = ou_workflow::WorkflowQuotaCache::new(
        datastores.cache_backend(),
        datastores.atomic_cache(),
        ou_workflow::workflow_quota_cache_ttl(env),
    );
    let store: Arc<dyn WorkflowStore> = Arc::new(
        PgWorkflowStore::new(
            pool.clone(),
            database.service(),
            db_config.encryption_secret,
            db_config.previous_encryption_secret,
        )
        .with_quota_cache(quota_cache)
        .with_auth_resolver(parts.resolver()),
    );
    let queue: Arc<dyn WorkflowQueue> =
        Arc::new(PgWorkflowQueue::new(PgJobQueue::new(pool.clone())));
    let model_store: Arc<dyn BaseModelStore> =
        Arc::new(PgBaseModelStore::new(pool.clone(), database.service()));

    // Share approval state across HTTP routes and workers: Valkey in HA mode, or PostgreSQL
    // (`ou_workflow_approvals`) in zero-Valkey mode so approvals raised by workers can always
    // be answered over HTTP and survive restarts (#14457 Finding 6).
    let approval_storage: Arc<dyn ApprovalStorage> = match &datastores.cache {
        Some(valkey) => Arc::new(ValkeyApprovalStorage::new(valkey)),
        None => Arc::new(PgApprovalStorage::new(pool.clone())),
    };

    // An AI step asks through the project's AI service, as everything else that asks the project's
    // AI does (#16893, #16894).
    let ai_backend = Arc::new(PgWorkflowAiBackend::new(
        parts,
        ai_service as Arc<dyn ProjectLlm>,
    ));
    let mail = Arc::new(crate::mail::mail_service(
        config,
        env,
        database,
        Some(datastores.cache_backend()),
    ));
    // A step that pages people pages as the worker's on-call jobs page: through the on-call
    // store and the live dispatcher, which reaches each person through their notification
    // rules - a custom channel only while custom channels are active.
    let paging_deps =
        ExecutorDeps::new(pool.clone(), database.service(), datastores.cache_backend())
            .with_env(env.clone())
            .with_billing_enabled(crate::billing_enabled(env))
            .with_mail_service(Arc::clone(&mail))
            .with_enterprise_features(crate::licensing::server_features(
                edition.is_enterprise(),
                crate::billing_enabled(env),
                database.licensing(),
            ))
            .with_workspace_messaging(Arc::new(database.workspace_messaging()));
    let on_call_backend = Arc::new(PgWorkflowOnCallPageBackend::new(
        pool.clone(),
        database.service(),
        Arc::new(paging_engine(&paging_deps)),
    ));
    let mut product_warnings = Vec::new();
    let server_products = ServerProducts::from_env(database.service(), env, &mut product_warnings);
    for warning in &product_warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let runbook_backend = Arc::new(
        PgWorkflowRunbookBackend::new(pool.clone(), database.service())
            .with_server_products(server_products),
    );
    let health_reader = Arc::new(PgClickHouseHealthReader::new(
        pool.clone(),
        datastores.clickhouse.clone(),
    ));
    let openstack_remediation = ou_ai::auto_remediation::RemediationServices::new(
        pool.clone(),
        database.service(),
        Arc::new(database.workspace_messaging()),
    )
    .with_dashboard_url(Some(config.base_url().to_owned()));
    let openstack_fix_proposer = Arc::new(
        ou_ai::auto_remediation::openstack_workflow_fix::PgOpenStackFixProposer::new(
            openstack_remediation,
        )
        .with_product_name(parts.product_name()),
    );

    let mut integration_backend = LiveIntegrationBackend::new()
        .with_pg_workspace_auth_with_secrets(
            pool,
            crate::keys::encryption_secret(env),
            env.previous_encryption_secret(),
        )
        .with_ssrf_policy(webhook_ssrf_policy(env))
        .with_smtp_ssrf_policy(build_smtp_ssrf_policy(env))
        .with_on_call_page_backend(on_call_backend)
        .with_runbook_backend(runbook_backend)
        .with_ai_backend(ai_backend)
        .with_openstack_fix_proposer(openstack_fix_proposer)
        .with_production_health_reader(health_reader)
        .with_mail_service(Arc::clone(&mail))
        .with_dashboard_url(config.base_url())
        // A workflow's texts and calls are held to its project, and paid for, as every message
        // the server sends for one (#15518).
        .with_project_send_checks(Arc::new(crate::features::project_send_checks(
            datastores,
            database,
            env,
            mail,
            config.base_url(),
        )));
    if let Some(irc_tls_connector) = build_irc_tls_connector(env) {
        integration_backend = integration_backend.with_irc_tls_connector(irc_tls_connector);
    }

    // An OAuth 2.0 variable's token, asked of its identity provider through the egress
    // checks the SMTP OAuth token endpoint goes through, under a lock every replica shares.
    let oauth_refresher = PgOAuth2TokenRefresher::new(
        database.service(),
        Arc::new(PinnedTokenTransport::new(
            build_smtp_ssrf_policy(env),
            outbound_user_agent(&env.app_version()),
        )),
        Semaphore::from_backend(datastores.cache.as_deref()),
    );

    let mut warnings = Vec::new();
    let config = WorkflowEngineConfig::from_env(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let engine = WorkflowEngine::new(WorkflowEngineParts {
        config,
        store: Arc::clone(&store),
        queue: Arc::clone(&queue),
        model_store: Arc::clone(&model_store),
        approval_store: Arc::new(ApprovalStore::new(approval_storage)),
        integration_backend: Arc::new(integration_backend),
        oauth_refresher: Arc::new(oauth_refresher),
    })
    // A run of a workflow with a step that runs code or calls out is held back from a trial
    // without a card.
    .with_trial_gate(database.trial_gate());
    WorkflowParts {
        engine: Arc::new(engine),
        store,
        queue,
        model_store,
    }
}

/// Builds the production [`WorkflowEngine`] on PostgreSQL (`PgWorkflowStore`,
/// `PgWorkflowQueue`, `PgBaseModelStore`), Valkey (`ValkeyApprovalStorage`) or
/// shared PostgreSQL (`PgApprovalStorage`), and [`LiveIntegrationBackend`],
/// honoring `WORKFLOW_TIMEOUT_IN_MS`, `WORKFLOW_SCRIPT_TIMEOUT_IN_MS`,
/// `ALLOW_PRIVATE_NETWORK_WEBHOOKS`, and `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`
/// from the environment (`#14459` F8), its Page steps paging through the notification channels
/// the edition has active, and its AI steps asking through `ai_service`.
pub(crate) fn engine(parts: WiringParts<'_>, ai_service: Arc<AiService>) -> Arc<WorkflowEngine> {
    build_parts(parts, ai_service).engine
}

/// The workflow service's way of starting a run by hand, as the MCP server's `trigger_workflow`
/// starts one (`ou_workflow::start_run_by_hand`, Node's `handleTriggerWorkflow`): on the workflow
/// tables and the queue the workflow routes write, as the caller. The MCP server is mounted
/// before the workflow routes (Node's order), so it is built of its own store and queue rather
/// than the routes' state; a run it queues is the same run the routes queue.
#[derive(Debug)]
pub(crate) struct McpWorkflowRunsOnTheQueue {
    store: Arc<dyn WorkflowStore>,
    queue: Arc<dyn WorkflowQueue>,
}

impl McpWorkflowRunsOnTheQueue {
    /// On the app's database, telling callers apart with `auth_resolver`.
    pub(crate) fn new(
        datastores: &Datastores,
        database: &AppDatabase,
        env: &EnvSource,
        auth_resolver: Arc<dyn AuthResolver>,
    ) -> Self {
        let pool = datastores.postgres.clone();
        let db_config = database.config();
        let quota_cache = ou_workflow::WorkflowQuotaCache::new(
            datastores.cache_backend(),
            datastores.atomic_cache(),
            ou_workflow::workflow_quota_cache_ttl(env),
        );
        let store = PgWorkflowStore::new(
            pool.clone(),
            database.service(),
            db_config.encryption_secret,
            db_config.previous_encryption_secret,
        )
        .with_auth_resolver(auth_resolver)
        .with_quota_cache(quota_cache);
        Self {
            store: Arc::new(store),
            queue: Arc::new(PgWorkflowQueue::new(PgJobQueue::new(pool))),
        }
    }
}

#[async_trait]
impl ou_mcp::McpWorkflowRuns for McpWorkflowRunsOnTheQueue {
    async fn start_run(
        &self,
        props: &InteractionProps,
        ask: ou_mcp::WorkflowRunAsk,
    ) -> Result<(), ou_mcp::WorkflowRunRefusal> {
        let ask = ou_workflow::RunByHandAsk {
            workflow_id: ask.workflow_id.to_string(),
            data: ask.data,
            is_dry_run: ask.is_dry_run,
            fail_on_unresolved_references: ask.fail_on_unresolved_references,
        };
        ou_workflow::start_run_by_hand(self.store.as_ref(), self.queue.as_ref(), props, ask)
            .await
            .map_err(|error| ou_mcp::WorkflowRunRefusal {
                status: error.http_status(),
                message: error.to_string(),
            })
    }
}

/// Builds the `/workflow/*` and `/api/huntress/webhook/{secretkey}` router backed
/// by PostgreSQL, `AppCache`, [`LiveIntegrationBackend`], the shared [`AuthResolver`], and
/// the server's [`ServerProducts`] (the routes Node refuses while Workflows is switched off
/// read the switch for every request), with what the server's start-up report says of its
/// parts: whether its OAuth 2.0 variables' tokens are asked of their identity providers,
/// and whether its routes read the product switches.
pub(crate) fn router(context: &Context<'_>, ai_service: Arc<AiService>) -> (Router, WiredParts) {
    let resolver: Arc<dyn AuthResolver> = context.auth.clone();
    let parts = build_parts(WiringParts::of(context), ai_service);
    let app_cache = context.datastores.app_cache();
    let limits = Arc::new(CacheRateLimitStore::new(Arc::clone(&app_cache)));
    // The cluster key and its wrong-key limit, which every route that takes the key keeps.
    let cluster_key_authorization = Arc::new(ClusterKeyAuthorization::new(
        context.env.get_non_empty("ONEUPTIME_SECRET"),
        context.signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(limits)),
        ClientIpResolver::from_env(context.env),
    ));
    let cluster_key = cluster_key_authorization.installation_cluster_key();
    // The products' warnings are said where the incidents' routes read them.
    let mut warnings = Vec::new();
    let server_products =
        ServerProducts::from_env(context.database.service(), context.env, &mut warnings);
    let state = WorkflowState {
        cluster_key,
        server_products: Some(server_products),
        store: parts.store,
        queue: parts.queue,
        model_store: parts.model_store,
        engine: parts.engine,
        schedule_reconciler: Mutex::new(BTreeMap::new()),
        huntress_deliveries: app_cache,
        member_tokens: Mutex::new(BTreeMap::new()),
        auth_resolver: Some(resolver),
        cluster_key_authorization: Some(cluster_key_authorization),
    };
    let wiring = vec![
        (
            "refreshes_oauth_tokens",
            state.engine.oauth_refresher.asks_identity_providers(),
        ),
        (
            "refuses_while_workflows_off",
            state.server_products.is_some(),
        ),
        (
            "limits_wrong_cluster_keys",
            state.cluster_key_authorization.is_some(),
        ),
    ];
    (ou_workflow::api::build_router(Arc::new(state)), wiring)
}

// ============================================================================
// Live Domain Backends wired into `LiveIntegrationBackend`
// ============================================================================

/// Live PostgreSQL + `ou-runbook` queue backend for `runbook-run`.
struct PgWorkflowRunbookBackend {
    pool: PgPool,
    service: Arc<PgService>,
    queue: PgRunbookQueueDispatcher,
    server_products: Option<ServerProducts>,
}

impl fmt::Debug for PgWorkflowRunbookBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkflowRunbookBackend")
            .finish_non_exhaustive()
    }
}

impl PgWorkflowRunbookBackend {
    fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        let queue = PgRunbookQueueDispatcher::new(PgJobQueue::new(pool.clone()));
        Self {
            pool,
            service,
            queue,
            server_products: None,
        }
    }

    fn with_server_products(mut self, server_products: ServerProducts) -> Self {
        self.server_products = Some(server_products);
        self
    }
}

const WORKFLOW_RUNBOOK_LOST_QUEUE_MINUTES: i64 = 5;
const WORKFLOW_RUNBOOK_NOT_QUEUED_REASON: &str =
    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";

fn build_workflow_runbook_step_executions(steps: Option<&Value>) -> Option<Value> {
    let parsed = read_runbook_steps(steps);
    if parsed.is_empty() {
        return None;
    }
    let mut normalized = move_approvals_before_their_steps(&parsed);
    if normalized.iter().any(|s| s.order.is_some()) {
        let mut indexed: Vec<(usize, RunbookStep)> = normalized.into_iter().enumerate().collect();
        indexed.sort_by(|(ia, a), (ib, b)| {
            a.order
                .unwrap_or(0)
                .cmp(&b.order.unwrap_or(0))
                .then_with(|| ia.cmp(ib))
        });
        normalized = indexed.into_iter().map(|(_, s)| s).collect();
    }
    let step_execs: Vec<Value> = normalized
        .into_iter()
        .map(|step| {
            json!({
                "step": step,
                "status": "Pending",
                "runnerJobId": Value::Null,
                "output": Value::Null,
                "errorMessage": Value::Null,
                "exitCode": Value::Null,
                "note": Value::Null,
                "startedAt": Value::Null,
                "completedAt": Value::Null,
            })
        })
        .collect();
    Some(Value::Array(step_execs))
}

#[async_trait]
impl RunbookStartBackend for PgWorkflowRunbookBackend {
    async fn start_runbook(
        &self,
        request: RunbookStartRequest,
    ) -> Result<RunbookStartResult, WorkflowError> {
        let project_uuid = Uuid::parse_str(request.project_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid projectId: {}", request.project_id))
        })?;
        let runbook_uuid = Uuid::parse_str(request.runbook_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid runbookId: {}", request.runbook_id))
        })?;

        if let Some(products) = &self.server_products {
            if products
                .off_reason_of_server_work(ProductKey::Runbooks)
                .await
                .is_some()
            {
                return Ok(RunbookStartResult {
                    started: false,
                    execution_id: String::new(),
                    status: String::new(),
                    error: Some("Runbooks is switched off on this server.".to_string()),
                });
            }
        }

        let project_blocked: Option<bool> = sqlx::query_scalar(
            r#"SELECT COALESCE("isBlocked", FALSE)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Project lookup failed: {e}")))?;
        if project_blocked != Some(false) {
            return Ok(RunbookStartResult {
                started: false,
                execution_id: String::new(),
                status: String::new(),
                error: Some(
                    "This project has been blocked. Please contact your administrator.".to_string(),
                ),
            });
        }

        let row: Option<(bool, String, Option<Value>)> = sqlx::query_as(
            "SELECT COALESCE(\"isEnabled\", true), COALESCE(\"name\", ''), \"steps\" FROM \"Runbook\" \
             WHERE \"_id\" = $1 AND \"projectId\" = $2 AND \"deletedAt\" IS NULL LIMIT 1",
        )
        .bind(runbook_uuid)
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Runbook lookup failed: {e}")))?;

        let Some((is_enabled, runbook_name, steps_json)) = row else {
            return Ok(RunbookStartResult {
                started: false,
                execution_id: String::new(),
                status: String::new(),
                error: Some(format!("Runbook {} was not found.", request.runbook_id)),
            });
        };
        if !is_enabled {
            return Ok(RunbookStartResult {
                started: false,
                execution_id: String::new(),
                status: String::new(),
                error: Some(format!("Runbook {} is disabled.", request.runbook_id)),
            });
        }
        let Some(step_executions) = build_workflow_runbook_step_executions(steps_json.as_ref())
        else {
            return Ok(RunbookStartResult {
                started: false,
                execution_id: String::new(),
                status: String::new(),
                error: Some(format!(
                    "Runbook {} has no steps to run.",
                    request.runbook_id
                )),
            });
        };

        let exec_table = find_table("RunbookExecution").ok_or_else(|| {
            WorkflowError::Internal("RunbookExecution table missing from schema".to_string())
        })?;
        let name_snapshot: String = if runbook_name.trim().is_empty() {
            "Runbook".to_string()
        } else {
            runbook_name.chars().take(100).collect()
        };
        let now = Utc::now();
        let stuck_after = now + ChronoDuration::minutes(WORKFLOW_RUNBOOK_LOST_QUEUE_MINUTES);
        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        data.insert(
            "runbookId".to_string(),
            Value::String(runbook_uuid.to_string()),
        );
        data.insert(
            "runbookNameSnapshot".to_string(),
            Value::String(name_snapshot),
        );
        data.insert("status".to_string(), Value::String("Scheduled".to_string()));
        data.insert("stepExecutions".to_string(), step_executions);
        data.insert(
            "stuckAfter".to_string(),
            Value::String(stuck_after.to_rfc3339()),
        );
        data.insert("requeueCount".to_string(), json!(0));
        data.insert(
            "triggerType".to_string(),
            Value::String("Workflow".to_string()),
        );
        data.insert(
            "triggerDetails".to_string(),
            json!({ "workflowId": request.workflow_id }),
        );
        if let Some(inputs) = request.inputs {
            data.insert("inputs".to_string(), Value::Object(inputs));
        } else {
            data.insert("inputs".to_string(), json!({}));
        }
        if let Some(iid) = request.incident_id {
            data.insert("incidentId".to_string(), Value::String(iid));
        }
        if let Some(aid) = request.alert_id {
            data.insert("alertId".to_string(), Value::String(aid));
        }

        let created = self
            .service
            .create(exec_table, data, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|e| {
                WorkflowError::Internal(format!("Could not create RunbookExecution: {e}"))
            })?;

        let exec_id_str = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let exec_uuid = Uuid::parse_str(&exec_id_str).map_err(|_| {
            WorkflowError::Internal("Created RunbookExecution had invalid _id".to_string())
        })?;

        if let Err(err) = self
            .queue
            .enqueue(QueuedRunbookJob {
                runbook_execution_id: exec_uuid,
                delay: Duration::ZERO,
                enqueued_at: now,
            })
            .await
        {
            let _ = sqlx::query(
                r#"UPDATE "RunbookExecution"
                   SET "status" = 'Failed',
                       "completedAt" = $2,
                       "failureReason" = $3,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Scheduled'"#,
            )
            .bind(exec_uuid)
            .bind(now)
            .bind(WORKFLOW_RUNBOOK_NOT_QUEUED_REASON)
            .execute(&self.pool)
            .await;
            return Err(WorkflowError::ServiceUnavailable(format!(
                "Could not queue runbook: {err}"
            )));
        }

        Ok(RunbookStartResult {
            started: true,
            execution_id: exec_id_str,
            status: "Scheduled".to_string(),
            error: None,
        })
    }
}

/// Live PostgreSQL + ClickHouse [`ProductionHealthReader`] for `verify-production-health`.
struct PgClickHouseHealthReader {
    pool: PgPool,
    clickhouse: ClickHouseClient,
}

impl fmt::Debug for PgClickHouseHealthReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgClickHouseHealthReader")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
struct SpanStatsRow {
    #[serde(default)]
    total_spans: u64,
    #[serde(default)]
    error_spans: u64,
    #[serde(default)]
    p99_ns: f64,
}

#[derive(Debug, Deserialize)]
struct ExceptionCountRow {
    #[serde(default)]
    exception_count: u64,
}

impl PgClickHouseHealthReader {
    fn new(pool: PgPool, clickhouse: ClickHouseClient) -> Self {
        Self { pool, clickhouse }
    }

    async fn query_cohort(
        &self,
        project_id: &str,
        service_id: &str,
        since_str: &str,
        version: Option<&str>,
    ) -> Result<CohortMetrics, WorkflowError> {
        let mut span_stmt = Statement::new();
        span_stmt
            .push_sql(
                "SELECT count() AS total_spans, \
                 countIf(statusCode = 2) AS error_spans, \
                 quantileExactIf(0.99)(durationUnixNano, durationUnixNano > 0) AS p99_ns \
                 FROM SpanItemV3 \
                 WHERE projectId = ",
            )
            .push_param(ChParamType::String, project_id)
            .push_sql(" AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id)
            .push_sql(" AND startTime >= ")
            .push_param(ChParamType::DateTime, since_str);
        if let Some(ver) = version {
            span_stmt
                .push_sql(" AND attributes['service.version'] = ")
                .push_param(ChParamType::String, ver);
        }

        let span_rows: Vec<SpanStatsRow> = self
            .clickhouse
            .query_statement_rows(&span_stmt, &QuerySettings::default())
            .await
            .unwrap_or_default();
        let (total_spans, error_spans, p99_ns) = span_rows
            .first()
            .map(|r| (r.total_spans, r.error_spans, r.p99_ns))
            .unwrap_or((0, 0, 0.0));

        let mut exc_stmt = Statement::new();
        exc_stmt
            .push_sql(
                "SELECT count() AS exception_count FROM ExceptionItemV3 \
                 WHERE projectId = ",
            )
            .push_param(ChParamType::String, project_id)
            .push_sql(" AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id)
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime, since_str);
        if let Some(ver) = version {
            exc_stmt
                .push_sql(" AND attributes['service.version'] = ")
                .push_param(ChParamType::String, ver);
        }
        let exc_count = self
            .clickhouse
            .query_statement_rows::<ExceptionCountRow>(&exc_stmt, &QuerySettings::default())
            .await
            .ok()
            .and_then(|rows| rows.first().map(|r| r.exception_count))
            .unwrap_or(0);

        let error_rate_percent = if total_spans > 0 {
            (error_spans as f64 / total_spans as f64) * 100.0
        } else {
            0.0
        };
        let exception_rate_percent = if total_spans > 0 {
            (exc_count as f64 / total_spans as f64) * 100.0
        } else {
            0.0
        };
        let p99_latency_ms = if p99_ns.is_finite() && p99_ns > 0.0 {
            p99_ns / 1_000_000.0
        } else {
            0.0
        };

        Ok(CohortMetrics {
            span_count: total_spans,
            error_rate_percent,
            p99_latency_ms,
            exception_rate_percent,
        })
    }
}

#[async_trait]
impl ProductionHealthReader for PgClickHouseHealthReader {
    async fn read_health(
        &self,
        query: &ProductionHealthQuery,
    ) -> Result<ProductionHealthSnapshot, WorkflowError> {
        let project_uuid = Uuid::parse_str(query.project_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid projectId: {}", query.project_id))
        })?;
        let service_uuid = Uuid::parse_str(query.service_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid serviceId: {}", query.service_id))
        })?;

        let service_name: Option<String> = sqlx::query_scalar(
            "SELECT \"name\" FROM \"Service\" \
             WHERE \"_id\" = $1 AND \"projectId\" = $2 AND \"deletedAt\" IS NULL LIMIT 1",
        )
        .bind(service_uuid)
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Service lookup failed: {e}")))?;
        if service_name.is_none() {
            return Err(WorkflowError::NotFound(format!(
                "Service {} was not found in this project.",
                query.service_id
            )));
        }

        let since =
            Utc::now() - ChronoDuration::minutes(i64::try_from(query.window_minutes).unwrap_or(10));
        let since_str = format_clickhouse_datetime(since);

        let (service, baseline, canary) = if let (Some(base_ver), Some(canary_ver)) = (
            query.baseline_version.as_deref(),
            query.canary_version.as_deref(),
        ) {
            let b = self
                .query_cohort(
                    &query.project_id,
                    &query.service_id,
                    &since_str,
                    Some(base_ver),
                )
                .await?;
            let c = self
                .query_cohort(
                    &query.project_id,
                    &query.service_id,
                    &since_str,
                    Some(canary_ver),
                )
                .await?;
            (None, Some(b), Some(c))
        } else {
            let s = self
                .query_cohort(&query.project_id, &query.service_id, &since_str, None)
                .await?;
            (Some(s), None, None)
        };

        let mut monitors = Vec::new();
        if query.check_monitors {
            let rows: Vec<(String, String, bool)> = sqlx::query_as(
                "SELECT m.\"name\", COALESCE(ms.\"name\", 'Unknown'), COALESCE(ms.\"isOperationalState\", false) \
                 FROM \"Monitor\" m \
                 LEFT JOIN \"MonitorStatus\" ms ON ms.\"_id\" = m.\"currentMonitorStatusId\" \
                 WHERE m.\"projectId\" = $1 AND m.\"deletedAt\" IS NULL \
                 AND COALESCE(m.\"isArchived\", false) = false \
                 AND COALESCE(m.\"disableActiveMonitoring\", false) = false \
                 AND EXISTS (SELECT 1 FROM \"MonitorService\" sm \
                             WHERE sm.\"monitorId\" = m.\"_id\" AND sm.\"serviceId\" = $2) \
                 LIMIT 100",
            )
            .bind(project_uuid)
            .bind(service_uuid)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| WorkflowError::Internal(format!("Service monitors lookup failed: {e}")))?;
            for (name, status_name, is_operational) in rows {
                monitors.push(MonitorObservation {
                    name,
                    status_name,
                    is_operational,
                });
            }
        }

        let mut slos = Vec::new();
        if query.check_slos {
            let rows: Vec<(String, Option<f64>, bool)> = sqlx::query_as(
                "SELECT s.\"name\", s.\"currentBurnRate\"::double precision, \
                        NOT COALESCE(s.\"deploymentsAllowed\", true) \
                 FROM \"ServiceLevelObjective\" s \
                 WHERE s.\"projectId\" = $1 AND s.\"deletedAt\" IS NULL \
                 AND COALESCE(s.\"isEnabled\", true) = true \
                 AND COALESCE(s.\"isArchived\", false) = false \
                 AND EXISTS (SELECT 1 FROM \"ServiceLevelObjectiveService\" slos \
                             WHERE slos.\"serviceLevelObjectiveId\" = s.\"_id\" AND slos.\"serviceId\" = $2) \
                 LIMIT 100",
            )
            .bind(project_uuid)
            .bind(service_uuid)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| WorkflowError::Internal(format!("Service SLO lookup failed: {e}")))?;
            for (name, burn_rate, deployment_frozen) in rows {
                slos.push(SloObservation {
                    name,
                    burn_rate: burn_rate.unwrap_or(0.0),
                    deployment_frozen,
                });
            }
        }

        Ok(ProductionHealthSnapshot {
            service_name,
            service,
            baseline,
            canary,
            slos,
            monitors,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{seed, TestResult, ALERT, PROJECT, WORKFLOW};
    use super::{
        build_irc_tls_connector, build_smtp_ssrf_policy, webhook_ssrf_policy,
        PgClickHouseHealthReader, PgWorkflowRunbookBackend, WorkflowEngineConfig,
    };
    use ou_config::EnvSource;
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_http_kit::AllowlistEntry;
    use ou_workflow::{
        ProductionHealthQuery, ProductionHealthReader, RunbookStartBackend, RunbookStartRequest,
        WorkflowError,
    };
    use serde_json::{json, Map, Value};
    use std::sync::Arc;
    use uuid::Uuid;

    /// Workflows reach private addresses only with `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true`, exactly
    /// as written, as in Node (`PrivateNetworkWebhookConfig`): a near miss keeps them shut.
    #[test]
    fn only_true_as_written_opens_private_addresses_to_workflows() {
        let policy = |value: &str| {
            let env = EnvSource::from_pairs([("ALLOW_PRIVATE_NETWORK_WEBHOOKS", value)]);
            webhook_ssrf_policy(&env).allow_private_networks
        };
        assert!(policy("true"));
        for near_miss in ["TRUE", "True", "1", "yes", "on", "false"] {
            assert!(!policy(near_miss), "{near_miss:?}");
        }
        assert!(!webhook_ssrf_policy(&EnvSource::new()).allow_private_networks);
    }

    /// `#17279`: where private addresses are blocked for the whole installation, no step says what
    /// became of a host name: not one of the engine (API, JavaScript), of the live integrations
    /// (Mattermost), nor one that connects to a mail, IRC or Zabbix server or a token URL.
    #[test]
    fn steps_explain_a_host_name_only_where_the_network_is_their_projects() {
        let explains = |env: EnvSource| {
            [
                WorkflowEngineConfig::from_env(&env, &mut Vec::new()).ssrf_policy,
                webhook_ssrf_policy(&env),
                build_smtp_ssrf_policy(&env),
            ]
            .map(|policy| !policy.opaque_errors)
        };
        assert_eq!(explains(EnvSource::new()), [true; 3]);
        for setting in ["BILLING_ENABLED", "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES"] {
            let blocking = EnvSource::from_pairs([(setting, "true")]);
            assert_eq!(explains(blocking), [false; 3], "{setting}");
        }
    }

    #[test]
    fn workflow_irc_tls_connector_builds_with_default_and_extra_ca_env() {
        assert!(build_irc_tls_connector(&EnvSource::new()).is_some());
        let env = EnvSource::from_pairs([("NODE_EXTRA_CA_CERTS", "/nonexistent/ca.pem")]);
        assert!(build_irc_tls_connector(&env).is_some());
    }

    #[test]
    fn smtp_and_webhook_ssrf_policies_honor_env_and_allowlists() {
        // Self-hosted defaults to allowing RFC1918 relays; explicit block or Cloud billing closes it.
        assert!(build_smtp_ssrf_policy(&EnvSource::new()).allow_private_networks);
        assert!(
            !build_smtp_ssrf_policy(&EnvSource::from_pairs([(
                "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
                "true"
            )]))
            .allow_private_networks
        );
        assert!(
            !build_smtp_ssrf_policy(&EnvSource::from_pairs([("BILLING_ENABLED", "true")]))
                .allow_private_networks
        );
        let policy = webhook_ssrf_policy(&EnvSource::from_pairs([(
            "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
            "10.0.0.0/8,hooks.internal\nhttps://mattermost.internal:8065/hooks/abc jira.internal.",
        )]));
        // What the notifications allow, read the same way.
        assert_eq!(
            policy.allowlist,
            [
                AllowlistEntry::Ipv4Cidr(10 << 24, 8),
                AllowlistEntry::ExactHost("hooks.internal".to_string()),
                AllowlistEntry::ExactHost("mattermost.internal".to_string()),
                AllowlistEntry::ExactHost("jira.internal".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn runbook_and_health_backends_execute_against_pg_and_clickhouse() -> TestResult {
        crate::test_logged();
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        seed(&pool).await?;
        crate::workers::ensure_queue(&pool).await?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));

        // 1. PgWorkflowRunbookBackend
        let rb_backend = PgWorkflowRunbookBackend::new(pool.clone(), Arc::clone(&service));
        assert!(format!("{rb_backend:?}").contains("PgWorkflowRunbookBackend"));
        assert!(matches!(
            rb_backend
                .start_runbook(RunbookStartRequest {
                    project_id: "bad".into(),
                    runbook_id: Uuid::new_v4().to_string(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                })
                .await,
            Err(WorkflowError::BadData(_))
        ));
        assert!(matches!(
            rb_backend
                .start_runbook(RunbookStartRequest {
                    project_id: PROJECT.into(),
                    runbook_id: "bad".into(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                })
                .await,
            Err(WorkflowError::BadData(_))
        ));
        let missing_rb = rb_backend
            .start_runbook(RunbookStartRequest {
                project_id: PROJECT.into(),
                runbook_id: Uuid::new_v4().to_string(),
                workflow_id: WORKFLOW.into(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            })
            .await?;
        assert!(!missing_rb.started);

        let rb_disabled = Uuid::new_v4();
        let rb_empty = Uuid::new_v4();
        let rb_enabled = Uuid::new_v4();
        let rb_steps = json!([
            {
                "id": "step-1",
                "type": "HttpRequest",
                "title": "Restart Service",
                "order": 1,
                "requireApproval": true
            }
        ]);
        sqlx::query(
            r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
               VALUES
                 ($1, 1, $2::uuid, 'Disabled RB', 'dis-rb', false, $5),
                 ($3, 1, $2::uuid, 'Empty RB', 'empty-rb', true, '[]'::jsonb),
                 ($4, 1, $2::uuid, 'Enabled RB', 'en-rb', true, $5)"#,
        )
        .bind(rb_disabled)
        .bind(PROJECT)
        .bind(rb_empty)
        .bind(rb_enabled)
        .bind(&rb_steps)
        .execute(&pool)
        .await?;

        let dis_res = rb_backend
            .start_runbook(RunbookStartRequest {
                project_id: PROJECT.into(),
                runbook_id: rb_disabled.to_string(),
                workflow_id: WORKFLOW.into(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            })
            .await?;
        assert!(!dis_res.started);
        assert!(dis_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("disabled")));

        // #16599: empty-steps runbook must be refused rather than creating NULL stepExecutions.
        let empty_res = rb_backend
            .start_runbook(RunbookStartRequest {
                project_id: PROJECT.into(),
                runbook_id: rb_empty.to_string(),
                workflow_id: WORKFLOW.into(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            })
            .await?;
        assert!(!empty_res.started);
        assert!(empty_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("no steps")));

        // #16599: blocked project must be refused.
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1::uuid"#)
            .bind(PROJECT)
            .execute(&pool)
            .await?;
        let blocked_res = rb_backend
            .start_runbook(RunbookStartRequest {
                project_id: PROJECT.into(),
                runbook_id: rb_enabled.to_string(),
                workflow_id: WORKFLOW.into(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            })
            .await?;
        assert!(!blocked_res.started);
        assert!(blocked_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("blocked")));
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = FALSE WHERE "_id" = $1::uuid"#)
            .bind(PROJECT)
            .execute(&pool)
            .await?;

        let mut inputs = Map::new();
        inputs.insert("env".into(), json!("prod"));
        let ok_rb = rb_backend
            .start_runbook(RunbookStartRequest {
                project_id: PROJECT.into(),
                runbook_id: rb_enabled.to_string(),
                workflow_id: WORKFLOW.into(),
                inputs: Some(inputs),
                incident_id: None,
                alert_id: Some(ALERT.into()),
            })
            .await?;
        assert!(ok_rb.started, "{ok_rb:?}");
        assert_eq!(ok_rb.status, "Scheduled");
        // #16599: RunbookExecution must carry snapshotted stepExecutions, stuckAfter, requeueCount=0.
        let exec_row: (
            Option<Value>,
            Option<chrono::DateTime<chrono::Utc>>,
            Option<i32>,
        ) = sqlx::query_as(
            r#"SELECT "stepExecutions", "stuckAfter", "requeueCount"
                   FROM "RunbookExecution"
                   WHERE "_id" = $1::uuid"#,
        )
        .bind(&ok_rb.execution_id)
        .fetch_one(&pool)
        .await?;
        let step_execs = exec_row
            .0
            .as_ref()
            .and_then(Value::as_array)
            .ok_or("stepExecutions must be populated array")?;
        // Legacy `requireApproval: true` on the sole step appends the "Approve the result" Manual step.
        assert_eq!(step_execs.len(), 2, "{step_execs:?}");
        assert_eq!(step_execs[0]["step"]["id"], json!("step-1"));
        assert_eq!(step_execs[0]["status"], json!("Pending"));
        assert_eq!(step_execs[1]["step"]["type"], json!("Manual"));
        assert_eq!(step_execs[1]["step"]["title"], json!("Approve the result"));
        assert_eq!(step_execs[1]["status"], json!("Pending"));
        assert!(exec_row.1.is_some(), "stuckAfter must be populated");
        assert_eq!(exec_row.2, Some(0), "requeueCount must default to 0");
        let queued_jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ou_jobs")
            .fetch_one(&pool)
            .await?;
        assert!(queued_jobs >= 1);

        // 2. PgClickHouseHealthReader
        let ch_url = std::env::var("OU_TEST_CLICKHOUSE_URL")
            .unwrap_or_else(|_| "http://default:password@127.0.0.1:58123".to_string());
        let parsed = url::Url::parse(&ch_url)?;
        let mut ch_cfg = ClickHouseConfig::new(format!(
            "{}://{}:{}",
            parsed.scheme(),
            parsed.host_str().unwrap_or("127.0.0.1"),
            parsed.port_or_known_default().unwrap_or(8123)
        ));
        ch_cfg.username = parsed.username().to_string();
        ch_cfg.password = parsed.password().unwrap_or_default().to_string();
        let ch = ClickHouseClient::new(ch_cfg)?;
        let reader = PgClickHouseHealthReader::new(pool.clone(), ch);
        assert!(format!("{reader:?}").contains("PgClickHouseHealthReader"));

        let make_hq = |project_id: &str,
                       service_id: &str,
                       baseline: Option<&str>,
                       canary: Option<&str>,
                       slos: bool,
                       monitors: bool| ProductionHealthQuery {
            project_id: project_id.into(),
            service_id: service_id.into(),
            window_minutes: 15,
            baseline_version: baseline.map(str::to_string),
            canary_version: canary.map(str::to_string),
            max_error_rate_percent: 5.0,
            max_p99_latency_ms: None,
            max_exception_rate_percent: None,
            check_slos: slos,
            max_slo_burn_rate: 2.0,
            check_monitors: monitors,
            allow_insufficient_data: false,
        };

        assert!(matches!(
            reader
                .read_health(&make_hq(
                    "bad",
                    &Uuid::new_v4().to_string(),
                    None,
                    None,
                    false,
                    false
                ))
                .await,
            Err(WorkflowError::BadData(_))
        ));
        assert!(matches!(
            reader
                .read_health(&make_hq(PROJECT, "bad", None, None, false, false))
                .await,
            Err(WorkflowError::BadData(_))
        ));
        assert!(matches!(
            reader
                .read_health(&make_hq(
                    PROJECT,
                    &Uuid::new_v4().to_string(),
                    None,
                    None,
                    false,
                    false
                ))
                .await,
            Err(WorkflowError::NotFound(_))
        ));

        let svc_id = Uuid::new_v4();
        let ms_id = Uuid::new_v4();
        let mon_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2::uuid, 'Checkout API', 'checkout-api')"#,
        )
        .bind(svc_id)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES ($1, 1, $2::uuid, 'Operational', 'ch-op', '#22c55e', 1, true)"#,
        )
        .bind(ms_id)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "disableActiveMonitoring")
               VALUES ($1, 1, $2::uuid, 'Checkout Health', 'chk-health', 'API', $3, false)"#,
        )
        .bind(mon_id)
        .bind(PROJECT)
        .bind(ms_id)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ($1, $2)"#)
            .bind(mon_id)
            .bind(svc_id)
            .execute(&pool)
            .await?;
        let slo_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "targetPercentage", "currentBurnRate", "deploymentsAllowed")
               VALUES ($1, 1, $2::uuid, '99.9% Availability', 'avail-slo', 99.9, 1.5, false)"#,
        )
        .bind(slo_id)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
               VALUES ($1, $2)"#,
        )
        .bind(slo_id)
        .bind(svc_id)
        .execute(&pool)
        .await?;

        let single = reader
            .read_health(&make_hq(
                PROJECT,
                &svc_id.to_string(),
                None,
                None,
                true,
                true,
            ))
            .await?;
        assert_eq!(single.service_name.as_deref(), Some("Checkout API"));
        assert!(single.service.is_some());
        assert_eq!(single.monitors.len(), 1);
        assert!(single.monitors[0].is_operational);
        assert_eq!(single.slos.len(), 1);
        assert!(single.slos[0].deployment_frozen);
        assert!((single.slos[0].burn_rate - 1.5).abs() < 1e-6);

        let canary = reader
            .read_health(&make_hq(
                PROJECT,
                &svc_id.to_string(),
                Some("1.0.0"),
                Some("1.1.0"),
                false,
                false,
            ))
            .await?;
        assert!(canary.baseline.is_some());
        assert!(canary.canary.is_some());

        assert!(rb_backend
            .start_runbook(RunbookStartRequest {
                project_id: "not-a-uuid".into(),
                runbook_id: rb_enabled.to_string(),
                workflow_id: WORKFLOW.into(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            })
            .await
            .is_err());
        assert!(rb_backend
            .start_runbook(RunbookStartRequest {
                project_id: PROJECT.into(),
                runbook_id: "not-a-uuid".into(),
                workflow_id: WORKFLOW.into(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            })
            .await
            .is_err());
        let missing_rb = rb_backend
            .start_runbook(RunbookStartRequest {
                project_id: PROJECT.into(),
                runbook_id: Uuid::new_v4().to_string(),
                workflow_id: WORKFLOW.into(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            })
            .await?;
        assert!(!missing_rb.started);
        Ok(())
    }
}

#[cfg(test)]
#[path = "workflow_error_tests.rs"]
mod workflow_error_tests;

#[cfg(test)]
#[path = "runbook_trigger_tests.rs"]
mod runbook_trigger_tests;
