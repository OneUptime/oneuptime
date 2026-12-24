//! Workflow engine and HTTP API (`/workflow/*` and `/api/huntress/webhook/{secretkey}`),
//! built on PostgreSQL (`PgWorkflowStore`, `PgWorkflowQueue`, `PgBaseModelStore`,
//! `PgApprovalStorage`), live outbound & domain integrations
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
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_domain_incidents::policy_runs::jobs::paging_engine;
use ou_domain_platform::production_health::LiveProductionHealth;
use ou_domain_security::playbook::respond::{
    describe_runbook_refusal, RunbookStartRefusal, RUNBOOK_RUN_NOT_QUEUED_REASON,
};
use ou_http_kit::{SsrfPolicy, TrustRoots};
use ou_jobs::PgJobQueue;
use ou_model_hooks::runbook_access::check_may_start;
use ou_model_hooks::runbook_run_steps::new_step_executions;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_runbook::{PgRunbookQueueDispatcher, QueuedRunbookJob, RunbookQueueDispatcher};
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use ou_workers::ExecutorDeps;
use ou_workflow::model_store::{finds_record, refused_or_failed};
use ou_workflow::oauth2_token::{
    outbound_user_agent, PgOAuth2TokenRefresher, PinnedTokenTransport,
};
use ou_workflow::{
    ApprovalStorage, ApprovalStore, BaseModelStore, IrcTlsConnector, KitIrcTlsConnector,
    LiveIntegrationBackend, PgApprovalStorage, PgBaseModelStore, PgWorkflowQueue, PgWorkflowStore,
    RunPrincipal, RunbookStartBackend, RunbookStartRequest, RunbookStartResult, WorkflowEngine,
    WorkflowEngineConfig, WorkflowEngineParts, WorkflowError, WorkflowQueue, WorkflowState,
    WorkflowStore,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::features::{Context, WiredParts, WiringParts};
use crate::left_in_valkey::Approvals;

mod ai_text;
mod on_call_page;
#[cfg(test)]
mod runbook_run_as_tests;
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
    SsrfPolicy::egress(blocks_private)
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
    match KitIrcTlsConnector::with_roots(&roots) {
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

    // In PostgreSQL (`ou_workflow_approvals`) on every server, so an approval that a worker asks
    // for can be given over HTTP (#14457 Finding 6), and neither a restart nor a Valkey that is
    // emptied loses it (#18722).
    let approval_storage: Arc<dyn ApprovalStorage> = match &datastores.left_in_valkey {
        Some(left) => Arc::new(Approvals::new(Arc::clone(left))),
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
    let health_reader = Arc::new(LiveProductionHealth::new(
        pool.clone(),
        database.service(),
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
        // The buttons of a request's message are checked with this key when somebody presses one.
        .with_token_signing_key(parts.signing_key.active_key())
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
/// `PgWorkflowQueue`, `PgBaseModelStore`, [`Approvals`]) and [`LiveIntegrationBackend`],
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

    /// Why the runbook is run for no record, when `request` names an incident or an alert that
    /// `caller`, the step's run, does not find.
    async fn missing_record(
        &self,
        request: &RunbookStartRequest,
        caller: &InteractionProps,
    ) -> Result<Option<String>, WorkflowError> {
        for (table, noun, named) in [
            ("Incident", "incident", &request.incident_id),
            ("Alert", "alert", &request.alert_id),
        ] {
            let Some(named) = named else { continue };
            let is_found = match Uuid::parse_str(named.trim()) {
                Ok(id) => finds_record(&self.service, caller, table, id).await?,
                Err(_) => false,
            };
            if !is_found {
                return Ok(Some(format!("There is no such {noun} in this project.")));
            }
        }
        Ok(None)
    }
}

const WORKFLOW_RUNBOOK_LOST_QUEUE_MINUTES: i64 = 5;

/// A runbook that was not started, and why.
fn not_started(why: String) -> RunbookStartResult {
    RunbookStartResult {
        started: false,
        execution_id: String::new(),
        status: String::new(),
        error: Some(why),
    }
}

/// A runbook that was not started, and why, in the words a playbook says it in too.
fn runbook_not_started(refusal: RunbookStartRefusal, runbook_id: &str) -> RunbookStartResult {
    not_started(describe_runbook_refusal(refusal, runbook_id))
}

#[async_trait]
impl RunbookStartBackend for PgWorkflowRunbookBackend {
    /// The run is written as OneUptime's own, so what the workflow runs as is asked first: whether
    /// it may start this runbook, and whether it finds the incident or the alert it is for.
    async fn start_runbook(
        &self,
        request: RunbookStartRequest,
        principal: &RunPrincipal,
    ) -> Result<RunbookStartResult, WorkflowError> {
        let project_uuid = Uuid::parse_str(request.project_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid projectId: {}", request.project_id))
        })?;
        let runbook_uuid = Uuid::parse_str(request.runbook_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid runbookId: {}", request.runbook_id))
        })?;
        let caller = principal.caller_in(project_uuid)?;

        if let Some(products) = &self.server_products {
            if products
                .off_reason_of_server_work(ProductKey::Runbooks)
                .await
                .is_some()
            {
                return Ok(runbook_not_started(
                    RunbookStartRefusal::ProductSwitchedOff,
                    &request.runbook_id,
                ));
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
            return Ok(not_started(
                "This project has been blocked. Please contact your administrator.".to_string(),
            ));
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
            return Ok(runbook_not_started(
                RunbookStartRefusal::NotFound,
                &request.runbook_id,
            ));
        };
        check_may_start(&self.service, project_uuid, runbook_uuid, &caller)
            .await
            .map_err(refused_or_failed)?;
        if let Some(missing) = self.missing_record(&request, &caller).await? {
            return Ok(not_started(missing));
        }
        if !is_enabled {
            return Ok(runbook_not_started(
                RunbookStartRefusal::TurnedOff,
                &request.runbook_id,
            ));
        }
        let step_executions = new_step_executions(steps_json.as_ref());
        if step_executions.is_empty() {
            return Ok(runbook_not_started(
                RunbookStartRefusal::NoSteps,
                &request.runbook_id,
            ));
        }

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
        data.insert("stepExecutions".to_string(), Value::Array(step_executions));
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
            tracing::error!(execution_id = %exec_uuid, error = %err, "a workflow's runbook could not be queued");
            let failed = sqlx::query(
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
            .bind(RUNBOOK_RUN_NOT_QUEUED_REASON)
            .execute(&self.pool)
            .await;
            if let Err(error) = failed {
                tracing::error!(execution_id = %exec_uuid, %error, "nor could its run be ended");
            }
            return Ok(RunbookStartResult {
                execution_id: exec_id_str,
                status: "Failed".to_string(),
                ..runbook_not_started(RunbookStartRefusal::NotQueued, &request.runbook_id)
            });
        }

        Ok(RunbookStartResult {
            started: true,
            execution_id: exec_id_str,
            status: "Scheduled".to_string(),
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{run_by_default, seed, TestResult, ALERT, PROJECT, WORKFLOW};
    use super::{
        build_irc_tls_connector, build_smtp_ssrf_policy, webhook_ssrf_policy,
        PgWorkflowRunbookBackend, WorkflowEngineConfig,
    };
    use ou_config::EnvSource;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_http_kit::AllowlistEntry;
    use ou_workflow::{RunbookStartBackend, RunbookStartRequest, WorkflowError};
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
    async fn the_runbook_backend_executes_against_pg() -> TestResult {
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
        let run = run_by_default();
        let rb_backend = PgWorkflowRunbookBackend::new(pool.clone(), Arc::clone(&service));
        assert!(format!("{rb_backend:?}").contains("PgWorkflowRunbookBackend"));
        assert!(matches!(
            rb_backend
                .start_runbook(
                    RunbookStartRequest {
                        project_id: "bad".into(),
                        runbook_id: Uuid::new_v4().to_string(),
                        workflow_id: WORKFLOW.into(),
                        inputs: None,
                        incident_id: None,
                        alert_id: None,
                    },
                    &run
                )
                .await,
            Err(WorkflowError::BadData(_))
        ));
        assert!(matches!(
            rb_backend
                .start_runbook(
                    RunbookStartRequest {
                        project_id: PROJECT.into(),
                        runbook_id: "bad".into(),
                        workflow_id: WORKFLOW.into(),
                        inputs: None,
                        incident_id: None,
                        alert_id: None,
                    },
                    &run
                )
                .await,
            Err(WorkflowError::BadData(_))
        ));
        let missing_rb = rb_backend
            .start_runbook(
                RunbookStartRequest {
                    project_id: PROJECT.into(),
                    runbook_id: Uuid::new_v4().to_string(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                },
                &run,
            )
            .await?;
        assert!(!missing_rb.started);
        assert_eq!(
            missing_rb.error.as_deref(),
            Some("The runbook this step runs no longer exists.")
        );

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
            .start_runbook(
                RunbookStartRequest {
                    project_id: PROJECT.into(),
                    runbook_id: rb_disabled.to_string(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                },
                &run,
            )
            .await?;
        assert!(!dis_res.started);
        assert_eq!(
            dis_res.error,
            Some(format!("The runbook \"{rb_disabled}\" is turned off. Turn it on, or pick another runbook on the playbook."))
        );

        // #16599: empty-steps runbook must be refused rather than creating NULL stepExecutions.
        let empty_res = rb_backend
            .start_runbook(
                RunbookStartRequest {
                    project_id: PROJECT.into(),
                    runbook_id: rb_empty.to_string(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                },
                &run,
            )
            .await?;
        assert!(!empty_res.started);
        assert_eq!(
            empty_res.error,
            Some(format!("The runbook \"{rb_empty}\" has no steps to run."))
        );

        // #16599: blocked project must be refused.
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1::uuid"#)
            .bind(PROJECT)
            .execute(&pool)
            .await?;
        let blocked_res = rb_backend
            .start_runbook(
                RunbookStartRequest {
                    project_id: PROJECT.into(),
                    runbook_id: rb_enabled.to_string(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                },
                &run,
            )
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
            .start_runbook(
                RunbookStartRequest {
                    project_id: PROJECT.into(),
                    runbook_id: rb_enabled.to_string(),
                    workflow_id: WORKFLOW.into(),
                    inputs: Some(inputs),
                    incident_id: None,
                    alert_id: Some(ALERT.into()),
                },
                &run,
            )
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

        assert!(rb_backend
            .start_runbook(
                RunbookStartRequest {
                    project_id: "not-a-uuid".into(),
                    runbook_id: rb_enabled.to_string(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                },
                &run
            )
            .await
            .is_err());
        assert!(rb_backend
            .start_runbook(
                RunbookStartRequest {
                    project_id: PROJECT.into(),
                    runbook_id: "not-a-uuid".into(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                },
                &run
            )
            .await
            .is_err());
        let missing_rb = rb_backend
            .start_runbook(
                RunbookStartRequest {
                    project_id: PROJECT.into(),
                    runbook_id: Uuid::new_v4().to_string(),
                    workflow_id: WORKFLOW.into(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                },
                &run,
            )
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
