//! Workflow engine and HTTP API (`/workflow/*` and `/api/huntress/webhook/{secretkey}`),
//! built on PostgreSQL (`PgWorkflowStore`, `PgWorkflowQueue`, `PgBaseModelStore`),
//! Valkey in HA mode (`ValkeyApprovalStorage`) or shared PostgreSQL storage
//! (`PgApprovalStorage`) in zero-Valkey mode, live outbound & domain integrations
//! (`LiveIntegrationBackend`, `ou-ai`, `ou-runbook`, On-Call paging, ClickHouse health
//! verification), and the shared `PgAuthResolver`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::agentic::{
    AgenticStepRunRequest, AgenticStepRunner, LlmCompletionBackend, ObservabilityToolExecutor,
};
use ou_ai::llm::LLMMessage;
use ou_ai::project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
use ou_ai::run_limits::PgAiRunLimitsReader;
use ou_ai::service::ProjectLlm;
use ou_ai::toolbox::{ClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext};
use ou_ai::WORKFLOW_AI_FEATURE;
use ou_base_api::AuthResolver;
use ou_cache::redis_semaphore::{PermitRequest, Semaphore};
use ou_config::{AppConfig, EnvSource};
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{find_table, InteractionProps, PgService, ReadAudience};
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageRequest, DirectPageTargets, DirectPageWorkflow, EscalationEngine,
};
use ou_domain_incidents::policy_runs::jobs::paging_engine;
use ou_domain_incidents::state::DomainError;
use ou_http_kit::{AllowlistEntry, SsrfPolicy, TrustRoots};
use ou_jobs::PgJobQueue;
use ou_runbook::{
    move_approvals_before_their_steps, PgRunbookQueueDispatcher, QueuedRunbookJob,
    RunbookQueueDispatcher, RunbookStep,
};
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use ou_workers::ExecutorDeps;
use ou_workflow::oauth2_token::{
    outbound_user_agent, PgOAuth2TokenRefresher, PinnedTokenTransport,
};
use ou_workflow::{
    AiGenerateTextRequest, AiGenerateTextResult, AiTextBackend, ApprovalStorage, ApprovalStore,
    BaseModelStore, CohortMetrics, IrcTlsConnector, LiveIntegrationBackend, MonitorObservation,
    OnCallPageAbout, OnCallPageAs, OnCallPageBackend, OnCallPageRequest, OnCallPageResult,
    PageTargetKind, PagedPerson, PgApprovalStorage, PgBaseModelStore, PgWorkflowQueue,
    PgWorkflowStore, ProductionHealthQuery, ProductionHealthReader, ProductionHealthSnapshot,
    RunbookStartBackend, RunbookStartRequest, RunbookStartResult, RustlsIrcTlsConnector,
    SloObservation, ValkeyApprovalStorage, WorkflowEngine, WorkflowEngineConfig,
    WorkflowEngineParts, WorkflowError, WorkflowQueue, WorkflowState, WorkflowStore,
};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise::EnterpriseContext;
use crate::features::{Context, WiredParts};

/// Production workflow engine and backing PostgreSQL stores.
#[derive(Debug)]
struct WorkflowParts {
    engine: Arc<WorkflowEngine>,
    store: Arc<dyn WorkflowStore>,
    queue: Arc<dyn WorkflowQueue>,
    model_store: Arc<dyn BaseModelStore>,
}

fn build_webhook_ssrf_policy(env: &EnvSource) -> SsrfPolicy {
    let mut warnings = Vec::new();
    // Only `true`, exactly as written, opens private addresses (Node's
    // `PrivateNetworkWebhookConfig`): `TRUE` or `1` keeps them shut, and is said in the log.
    let allow_private =
        env.parse_switch("ALLOW_PRIVATE_NETWORK_WEBHOOKS", false, true, &mut warnings);
    let allowlist = env
        .get_non_empty("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST")
        .map(|raw| {
            raw.split(',')
                .filter_map(AllowlistEntry::parse)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    SsrfPolicy {
        allow_private_networks: allow_private,
        allowlist,
        ..SsrfPolicy::default()
    }
}

fn build_smtp_ssrf_policy(env: &EnvSource) -> SsrfPolicy {
    let billing_enabled = crate::billing_enabled(env);
    let mut warnings = Vec::new();
    let block_private = env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        billing_enabled,
        false,
        &mut warnings,
    );
    // Self-hosted installs allow RFC1918 private SMTP/IRC/Zabbix relays unless
    // `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true`; loopback, link-local, and cloud
    // metadata (169.254.169.254) remain unconditionally forbidden by `SsrfPolicy`.
    SsrfPolicy {
        allow_private_networks: !billing_enabled && !block_private,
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

fn build_parts(
    datastores: &Datastores,
    database: &AppDatabase,
    config: &AppConfig,
    env: &EnvSource,
    edition: &Edition,
    auth_resolver: Option<Arc<dyn AuthResolver>>,
    enterprise: Option<&EnterpriseContext<'_>>,
) -> WorkflowParts {
    let pool = datastores.postgres.clone();
    let db_config = database.config();
    let quota_cache = ou_workflow::WorkflowQuotaCache::new(
        datastores.cache_backend(),
        datastores.atomic_cache(),
        ou_workflow::workflow_quota_cache_ttl(env),
    );
    let mut pg_store = PgWorkflowStore::new(
        pool.clone(),
        database.service(),
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    )
    .with_quota_cache(quota_cache);
    if let Some(resolver) = auth_resolver {
        pg_store = pg_store.with_auth_resolver(resolver);
    }
    let store: Arc<dyn WorkflowStore> = Arc::new(pg_store);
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

    let ai_backend = Arc::new(PgWorkflowAiBackend::new(
        datastores, database, config, env, edition, enterprise,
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
        ),
    );

    let mut integration_backend = LiveIntegrationBackend::new()
        .with_pg_workspace_auth_with_secrets(
            pool,
            crate::keys::encryption_secret(env),
            env.previous_encryption_secret(),
        )
        .with_ssrf_policy(build_webhook_ssrf_policy(env))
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
/// from `env` (`#14459` F8), its Page steps paging through the notification channels
/// `edition` has active.
pub fn engine_with_env(
    datastores: &Datastores,
    database: &AppDatabase,
    config: &AppConfig,
    env: &EnvSource,
    edition: &Edition,
) -> Arc<WorkflowEngine> {
    build_parts(datastores, database, config, env, edition, None, None).engine
}

/// Builds the `/workflow/*` and `/api/huntress/webhook/{secretkey}` router backed
/// by PostgreSQL, `AppCache`, [`LiveIntegrationBackend`], the shared [`AuthResolver`], and
/// the server's [`ServerProducts`] (the routes Node refuses while Workflows is switched off
/// read the switch for every request), with what the server's start-up report says of its
/// parts: whether its OAuth 2.0 variables' tokens are asked of their identity providers,
/// and whether its routes read the product switches.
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

pub fn router(context: &Context<'_>) -> (Router, WiredParts) {
    let resolver: Arc<dyn AuthResolver> = context.auth.clone();
    let enterprise = EnterpriseContext::of(context);
    let parts = build_parts(
        context.datastores,
        context.database,
        context.config,
        context.env,
        context.edition,
        Some(Arc::clone(&resolver)),
        Some(&enterprise),
    );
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

/// Live PostgreSQL-backed [`OnCallPageBackend`] creating Alerts, starting
/// `OnCallDutyPolicyExecutionLog` runs (picked up by `OnCallDutyPolicy:ExecutePending`),
/// and paging people, teams and on-call schedules directly as Node's `startDirectPage` did
/// ([`EscalationEngine::start_direct_page`]): a run with its timeline, each person reached
/// through their notification rules by `pager`.
struct PgWorkflowOnCallPageBackend {
    pool: PgPool,
    service: Arc<PgService>,
    pager: Arc<EscalationEngine>,
}

impl fmt::Debug for PgWorkflowOnCallPageBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkflowOnCallPageBackend")
            .finish_non_exhaustive()
    }
}

impl PgWorkflowOnCallPageBackend {
    fn new(pool: PgPool, service: Arc<PgService>, pager: Arc<EscalationEngine>) -> Self {
        Self {
            pool,
            service,
            pager,
        }
    }

    async fn resolve_default_alert_severity(
        &self,
        project_uuid: Uuid,
        requested: Option<&str>,
    ) -> Option<Uuid> {
        if let Some(raw) = requested {
            if let Ok(uuid) = Uuid::parse_str(raw.trim()) {
                return Some(uuid);
            }
            let by_name: Option<Uuid> = sqlx::query_scalar(
                "SELECT \"_id\" FROM \"AlertSeverity\" \
                 WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL \
                 AND LOWER(TRIM(\"name\")) = LOWER(TRIM($2)) LIMIT 1",
            )
            .bind(project_uuid)
            .bind(raw.trim())
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();
            if by_name.is_some() {
                return by_name;
            }
        }
        sqlx::query_scalar(
            "SELECT \"_id\" FROM \"AlertSeverity\" \
             WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL \
             ORDER BY \"order\" ASC, \"_id\" ASC LIMIT 1",
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
    }

    async fn resolve_default_alert_state(&self, project_uuid: Uuid) -> Option<Uuid> {
        sqlx::query_scalar(
            "SELECT \"_id\" FROM \"AlertState\" \
             WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL \
             AND \"isCreatedState\" = true ORDER BY \"order\" ASC LIMIT 1",
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
    }

    async fn resolve_users_by_ids_and_emails(
        &self,
        project_uuid: Uuid,
        ids: &[String],
        emails: &[String],
    ) -> Result<Vec<PagedPerson>, WorkflowError> {
        let mut candidate_uuids: Vec<Uuid> = ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s.trim()).ok())
            .collect();
        let lower_emails: Vec<String> = emails
            .iter()
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        if !lower_emails.is_empty() {
            let from_email: Vec<Uuid> = sqlx::query_scalar(
                "SELECT \"_id\" FROM \"User\" \
                 WHERE LOWER(\"email\") = ANY($1) AND \"deletedAt\" IS NULL",
            )
            .bind(&lower_emails)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| WorkflowError::Internal(format!("User email lookup failed: {e}")))?;
            candidate_uuids.extend(from_email);
        }
        if candidate_uuids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT DISTINCT u.\"_id\"::text, u.\"name\", u.\"email\" \
             FROM \"User\" u \
             INNER JOIN \"TeamMember\" tm ON tm.\"userId\" = u.\"_id\" \
             WHERE tm.\"projectId\" = $1 AND u.\"_id\" = ANY($2) \
             AND tm.\"hasAcceptedInvitation\" = true \
             AND tm.\"deletedAt\" IS NULL AND u.\"deletedAt\" IS NULL",
        )
        .bind(project_uuid)
        .bind(&candidate_uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Project member lookup failed: {e}")))?;

        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for (uid, name, email) in rows {
            if seen.insert(uid.to_ascii_lowercase()) {
                let display = name
                    .filter(|n| !n.trim().is_empty())
                    .or_else(|| email.clone())
                    .unwrap_or_else(|| uid.clone());
                out.push(PagedPerson {
                    user_id: uid,
                    name: display,
                    email,
                });
            }
        }
        Ok(out)
    }

    /// Which of `ids` name a row of `table` in the project: the teams and on-call schedules a
    /// page names that are there to page (`OnCallPageService.resolveTargets`).
    async fn ids_in_project(
        &self,
        table: ProjectTable,
        project_uuid: Uuid,
        ids: &[String],
    ) -> Result<Vec<String>, WorkflowError> {
        let uuids: Vec<Uuid> = ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s.trim()).ok())
            .collect();
        if uuids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = match table {
            ProjectTable::Team => {
                "SELECT \"_id\" FROM \"Team\" \
                 WHERE \"projectId\" = $1 AND \"_id\" = ANY($2) AND \"deletedAt\" IS NULL"
            }
            ProjectTable::OnCallSchedule => {
                "SELECT \"_id\" FROM \"OnCallDutyPolicySchedule\" \
                 WHERE \"projectId\" = $1 AND \"_id\" = ANY($2) AND \"deletedAt\" IS NULL"
            }
        };
        let found: Vec<Uuid> = sqlx::query_scalar(sql)
            .bind(project_uuid)
            .bind(&uuids)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| WorkflowError::Internal(format!("{} lookup failed: {e}", table.noun())))?;
        let found: BTreeSet<Uuid> = found.into_iter().collect();
        let mut seen = BTreeSet::new();
        Ok(uuids
            .into_iter()
            .filter(|id| found.contains(id) && seen.insert(*id))
            .map(|id| id.to_string())
            .collect())
    }

    /// The workflow's name now, which its page's run records (Node's `props.workflowName`);
    /// none for a workflow that is not one, which names no workflow on the run.
    async fn workflow_of(&self, workflow_id: &str) -> Option<DirectPageWorkflow> {
        let id = Uuid::parse_str(workflow_id.trim()).ok()?;
        let name: Option<String> = sqlx::query_scalar(
            "SELECT \"name\" FROM \"Workflow\" WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(workflow_id = %id, error = %err, "Could not read the name of a workflow paging people");
            None
        })
        .flatten();
        Some(DirectPageWorkflow {
            id: id.to_string(),
            name: name.unwrap_or_default(),
        })
    }

    /// The people a page reached, by name, in the order they were paged (`nameOutcome`).
    async fn name_people(&self, user_ids: &[String]) -> Result<Vec<PagedPerson>, WorkflowError> {
        let uuids: Vec<Uuid> = user_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s.trim()).ok())
            .collect();
        if uuids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT \"_id\", \"name\", \"email\" FROM \"User\" WHERE \"_id\" = ANY($1)",
        )
        .bind(&uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Paged people lookup failed: {e}")))?;
        let by_id: BTreeMap<Uuid, (Option<String>, Option<String>)> = rows
            .into_iter()
            .map(|(id, name, email)| (id, (name, email)))
            .collect();
        Ok(uuids
            .into_iter()
            .map(|id| {
                let (name, email) = by_id.get(&id).cloned().unwrap_or((None, None));
                let user_id = id.to_string();
                let display = name
                    .filter(|n| !n.trim().is_empty())
                    .or_else(|| email.clone())
                    .unwrap_or_else(|| user_id.clone());
                PagedPerson {
                    user_id,
                    name: display,
                    email,
                }
            })
            .collect())
    }
}

/// A table whose rows a page names by id.
#[derive(Debug, Clone, Copy)]
enum ProjectTable {
    Team,
    OnCallSchedule,
}

impl ProjectTable {
    fn noun(self) -> &'static str {
        match self {
            Self::Team => "Team",
            Self::OnCallSchedule => "On-call schedule",
        }
    }
}

struct PageSubject {
    alert_uuid: Option<Uuid>,
    incident_uuid: Option<Uuid>,
    event_type: &'static str,
    record_title: String,
    record_label: String,
}

impl PgWorkflowOnCallPageBackend {
    async fn resolve_page_subject(
        &self,
        project_uuid: Uuid,
        about: &OnCallPageAbout,
    ) -> Result<Result<PageSubject, OnCallPageResult>, WorkflowError> {
        let (alert_uuid, incident_uuid, event_type, record_title) = match about {
            OnCallPageAbout::NewAlert {
                title,
                message,
                alert_severity,
            } => {
                let alert_table = find_table("Alert").ok_or_else(|| {
                    WorkflowError::Internal("Alert table missing from schema".to_string())
                })?;
                let mut data = Map::new();
                data.insert(
                    "projectId".to_string(),
                    Value::String(project_uuid.to_string()),
                );
                data.insert("title".to_string(), Value::String(title.clone()));
                if let Some(msg) = message {
                    data.insert("description".to_string(), Value::String(msg.clone()));
                }
                if let Some(sev_id) = self
                    .resolve_default_alert_severity(project_uuid, alert_severity.as_deref())
                    .await
                {
                    data.insert(
                        "alertSeverityId".to_string(),
                        Value::String(sev_id.to_string()),
                    );
                }
                if let Some(state_id) = self.resolve_default_alert_state(project_uuid).await {
                    data.insert(
                        "currentAlertStateId".to_string(),
                        Value::String(state_id.to_string()),
                    );
                }
                let created = self
                    .service
                    .create(alert_table, data, &InteractionProps::root(), Vec::new())
                    .await
                    .map_err(|e| WorkflowError::BadData(format!("Could not create Alert: {e}")))?;
                let aid = created
                    .record
                    .get("_id")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                (aid, None, "AlertCreated", title.clone())
            }
            OnCallPageAbout::Incident { incident_id } => {
                let iid = Uuid::parse_str(incident_id.trim()).map_err(|_| {
                    WorkflowError::BadData(format!("Invalid incidentId: {incident_id}"))
                })?;
                let exists: Option<(String,)> = sqlx::query_as(
                    "SELECT \"title\" FROM \"Incident\" \
                     WHERE \"_id\" = $1 AND \"projectId\" = $2 AND \"deletedAt\" IS NULL LIMIT 1",
                )
                .bind(iid)
                .bind(project_uuid)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| WorkflowError::Internal(format!("Incident lookup failed: {e}")))?;
                let Some((title,)) = exists else {
                    let msg = format!("Incident {incident_id} was not found in this project.");
                    return Ok(Err(OnCallPageResult {
                        succeeded: false,
                        summary: msg.clone(),
                        paged_users: Vec::new(),
                        started_policy_ids: Vec::new(),
                        alert_id: None,
                        incident_id: None,
                        error: Some(msg),
                    }));
                };
                (None, Some(iid), "IncidentCreated", title)
            }
            OnCallPageAbout::Alert { alert_id } => {
                let aid = Uuid::parse_str(alert_id.trim())
                    .map_err(|_| WorkflowError::BadData(format!("Invalid alertId: {alert_id}")))?;
                let exists: Option<(String,)> = sqlx::query_as(
                    "SELECT \"title\" FROM \"Alert\" \
                     WHERE \"_id\" = $1 AND \"projectId\" = $2 AND \"deletedAt\" IS NULL LIMIT 1",
                )
                .bind(aid)
                .bind(project_uuid)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| WorkflowError::Internal(format!("Alert lookup failed: {e}")))?;
                let Some((title,)) = exists else {
                    let msg = format!("Alert {alert_id} was not found in this project.");
                    return Ok(Err(OnCallPageResult {
                        succeeded: false,
                        summary: msg.clone(),
                        paged_users: Vec::new(),
                        started_policy_ids: Vec::new(),
                        alert_id: None,
                        incident_id: None,
                        error: Some(msg),
                    }));
                };
                (Some(aid), None, "AlertCreated", title)
            }
        };

        let record_label = if incident_uuid.is_some() {
            format!("incident \"{record_title}\"")
        } else {
            format!("alert \"{record_title}\"")
        };
        Ok(Ok(PageSubject {
            alert_uuid,
            incident_uuid,
            event_type,
            record_title,
            record_label,
        }))
    }

    async fn page_on_call_policies(
        &self,
        project_uuid: Uuid,
        subject: &PageSubject,
        target_ids: &[String],
        is_observer: bool,
        observer_note: &str,
    ) -> Result<OnCallPageResult, WorkflowError> {
        let policy_uuids: Vec<Uuid> = target_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s.trim()).ok())
            .collect();
        let valid_policies: Vec<(Uuid, String)> = if policy_uuids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                "SELECT \"_id\", \"name\" FROM \"OnCallDutyPolicy\" \
                 WHERE \"projectId\" = $1 AND \"_id\" = ANY($2) AND \"deletedAt\" IS NULL",
            )
            .bind(project_uuid)
            .bind(&policy_uuids)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| WorkflowError::Internal(format!("On-call policy lookup failed: {e}")))?
        };

        let exec_table = find_table("OnCallDutyPolicyExecutionLog").ok_or_else(|| {
            WorkflowError::Internal(
                "OnCallDutyPolicyExecutionLog table missing from schema".to_string(),
            )
        })?;
        let mut started_ids = Vec::new();
        let mut started_names = Vec::new();
        for (policy_id, name) in valid_policies {
            let mut data = Map::new();
            data.insert(
                "projectId".to_string(),
                Value::String(project_uuid.to_string()),
            );
            data.insert(
                "onCallDutyPolicyId".to_string(),
                Value::String(policy_id.to_string()),
            );
            data.insert("status".to_string(), Value::String("Scheduled".to_string()));
            data.insert(
                "statusMessage".to_string(),
                Value::String("Scheduled by workflow step.".to_string()),
            );
            data.insert(
                "userNotificationEventType".to_string(),
                Value::String(subject.event_type.to_string()),
            );
            data.insert("isObserverPage".to_string(), Value::Bool(is_observer));
            if let Some(aid) = subject.alert_uuid {
                data.insert(
                    "triggeredByAlertId".to_string(),
                    Value::String(aid.to_string()),
                );
            }
            if let Some(iid) = subject.incident_uuid {
                data.insert(
                    "triggeredByIncidentId".to_string(),
                    Value::String(iid.to_string()),
                );
            }
            self.service
                .create(exec_table, data, &InteractionProps::root(), Vec::new())
                .await
                .map_err(|e| {
                    WorkflowError::Internal(format!(
                        "Could not schedule on-call policy {policy_id}: {e}"
                    ))
                })?;
            started_ids.push(policy_id.to_string());
            started_names.push(name);
        }

        let succeeded = !started_ids.is_empty();
        let summary = if succeeded {
            format!(
                "Started on-call {} {}{observer_note} for {}.",
                if started_names.len() == 1 {
                    "policy"
                } else {
                    "policies"
                },
                started_names.join(", "),
                subject.record_label
            )
        } else {
            format!(
                "Nobody was paged about {}: no matching on-call policy was found.",
                subject.record_label
            )
        };
        Ok(OnCallPageResult {
            succeeded,
            error: (!succeeded).then(|| summary.clone()),
            summary,
            paged_users: Vec::new(),
            started_policy_ids: started_ids,
            alert_id: subject.alert_uuid.map(|u| u.to_string()),
            incident_id: subject.incident_uuid.map(|u| u.to_string()),
        })
    }
}

#[async_trait]
impl OnCallPageBackend for PgWorkflowOnCallPageBackend {
    async fn page(&self, request: OnCallPageRequest) -> Result<OnCallPageResult, WorkflowError> {
        let project_uuid = Uuid::parse_str(request.project_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid projectId: {}", request.project_id))
        })?;

        let subject = match self
            .resolve_page_subject(project_uuid, &request.about)
            .await?
        {
            Ok(subject) => subject,
            Err(not_found) => return Ok(not_found),
        };

        let is_observer = request.page_as == OnCallPageAs::Observers;
        let observer_note = if is_observer { " as observers" } else { "" };

        if request.target_kind == PageTargetKind::OnCallPolicies {
            return self
                .page_on_call_policies(
                    project_uuid,
                    &subject,
                    &request.target_ids,
                    is_observer,
                    observer_note,
                )
                .await;
        }

        // People, teams and schedules are paged directly, with no policy behind the page
        // (`OnCallDutyPolicyExecutionLogService.startDirectPage`).
        let mut targets = DirectPageTargets::default();
        match request.target_kind {
            PageTargetKind::Users => {
                targets.user_ids = self
                    .resolve_users_by_ids_and_emails(
                        project_uuid,
                        &request.target_ids,
                        &request.target_emails,
                    )
                    .await?
                    .into_iter()
                    .map(|person| person.user_id)
                    .collect();
            }
            PageTargetKind::Teams => {
                targets.team_ids = self
                    .ids_in_project(ProjectTable::Team, project_uuid, &request.target_ids)
                    .await?;
            }
            PageTargetKind::OnCallSchedules => {
                targets.schedule_ids = self
                    .ids_in_project(
                        ProjectTable::OnCallSchedule,
                        project_uuid,
                        &request.target_ids,
                    )
                    .await?;
            }
            PageTargetKind::OnCallPolicies => {}
        }

        let paged_users = if targets.count() == 0 {
            Vec::new()
        } else {
            let about = match (subject.incident_uuid, subject.alert_uuid) {
                (Some(iid), _) => DirectPageAbout::Incident {
                    id: iid.to_string(),
                },
                (None, Some(aid)) => DirectPageAbout::Alert {
                    id: aid.to_string(),
                },
                (None, None) => {
                    return Err(WorkflowError::Internal(
                        "The alert to page about was not created.".to_string(),
                    ))
                }
            };
            let run = self
                .pager
                .start_direct_page(DirectPageRequest {
                    project_id: project_uuid.to_string(),
                    about,
                    title: subject.record_title,
                    targets,
                    workflow: self.workflow_of(&request.workflow_id).await,
                    is_observer_page: is_observer,
                })
                .await
                .map_err(|err| match err {
                    DomainError::BadData(message) => WorkflowError::BadData(message),
                    other => {
                        tracing::error!(
                            project_id = %project_uuid,
                            workflow_id = %request.workflow_id,
                            error = %other,
                            "A workflow's page could not be sent"
                        );
                        WorkflowError::Internal(format!(
                            "Nobody was paged about {}: the page could not be sent.",
                            subject.record_label
                        ))
                    }
                })?;
            let paged_ids: Vec<String> = run
                .outcome
                .paged
                .iter()
                .map(|paged| paged.user_id.clone())
                .collect();
            self.name_people(&paged_ids).await?
        };

        let succeeded = !paged_users.is_empty();
        let names: Vec<&str> = paged_users.iter().map(|p| p.name.as_str()).collect();
        let summary = if succeeded {
            format!(
                "Paged {}{observer_note} about {}.",
                names.join(", "),
                subject.record_label
            )
        } else {
            format!("Nobody was paged about {}.", subject.record_label)
        };
        Ok(OnCallPageResult {
            succeeded,
            error: (!succeeded).then(|| summary.clone()),
            summary,
            paged_users,
            started_policy_ids: Vec::new(),
            alert_id: subject.alert_uuid.map(|u| u.to_string()),
            incident_id: subject.incident_uuid.map(|u| u.to_string()),
        })
    }
}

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
    let steps_val = steps?;
    let parsed: Vec<RunbookStep> = serde_json::from_value(steps_val.clone()).ok()?;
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
                idempotency_key: Some(format!("workflow-runbook:{exec_uuid}")),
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

/// Maximum concurrent `ai-generate-text` executions per project
/// (`MAX_CONCURRENT_WORKFLOW_AI_CALLS_PER_PROJECT`).
const MAX_CONCURRENT_WORKFLOW_AI_CALLS_PER_PROJECT: u32 = 3;
/// Valkey semaphore namespace matching Node's `GenerateText.ts`.
const WORKFLOW_AI_SEMAPHORE_NAMESPACE: &str = "workflow-ai";
/// Maximum observability tool calls per `ai-generate-text` execution (`MAX_WORKFLOW_AI_TOOL_CALLS`).
const WORKFLOW_AI_MAX_TOOL_CALLS: u64 = 25;
/// Maximum total tokens per `ai-generate-text` execution (`MAX_WORKFLOW_AI_TOTAL_TOKENS`).
const WORKFLOW_AI_MAX_TOTAL_TOKENS: u64 = 100_000;
/// Maximum agentic turns allowed for `ai-generate-text` (`MAX_WORKFLOW_AI_MAX_STEPS`).
const MAX_WORKFLOW_AI_STEPS: u32 = 15;
/// Refusal returned when a project already holds all concurrency permits (`GenerateText.ts`).
const WORKFLOW_AI_CONCURRENCY_ERROR: &str =
    "Too many AI workflow requests are already running for this project. Please try again shortly.";

/// Live `ou-ai` [`AgenticStepRunner`] + [`ou_ai::AiService`] backend for `ai-generate-text`:
/// wires AI credit auto-recharge, owner notifications, operator Slack webhook, dashboard URL,
/// `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, non-private scoped Observability Toolbox, multi-step
/// loop, structured JSON `outputSchema` validation + repair turn, wall-clock timeout, and the
/// per-project Valkey concurrency semaphore (`workflow-ai`, cap 3).
struct PgWorkflowAiBackend {
    pool: PgPool,
    service: Arc<PgService>,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    llm: Arc<dyn ProjectLlm>,
    semaphore: Semaphore,
    dashboard_url: String,
    #[cfg(test)]
    observability_override: Option<Arc<dyn ObservabilityToolExecutor>>,
}

impl fmt::Debug for PgWorkflowAiBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkflowAiBackend")
            .field("dashboard_url", &self.dashboard_url)
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

impl PgWorkflowAiBackend {
    fn new(
        datastores: &Datastores,
        database: &AppDatabase,
        config: &AppConfig,
        env: &EnvSource,
        edition: &Edition,
        enterprise: Option<&EnterpriseContext<'_>>,
    ) -> Self {
        let pool = datastores.postgres.clone();
        let service = database.service();
        let charger = crate::features::ai_credit_charger_for(edition, enterprise, database);
        let ai_service = crate::features::build_ai_service_from_components(
            datastores, database, config, env, charger,
        );
        let clickhouse = crate::features::ai_clickhouse_query_client(env, &datastores.clickhouse);
        Self {
            pool,
            service,
            clickhouse,
            llm: ai_service as Arc<dyn ProjectLlm>,
            semaphore: Semaphore::from_backend(datastores.cache.as_deref()),
            dashboard_url: format!("{}/dashboard", config.base_url()),
            #[cfg(test)]
            observability_override: None,
        }
    }

    fn build_observability_executor(
        &self,
        project_uuid: Uuid,
    ) -> Arc<dyn ObservabilityToolExecutor> {
        #[cfg(test)]
        if let Some(override_exec) = &self.observability_override {
            return Arc::clone(override_exec);
        }
        // Scope the workflow observability toolbox to the project's non-private `ReadAudience`
        // (`shared_report_of: Some(Uuid::nil())` + `ReadAudience::of_project(project_uuid)`) so
        // private incidents, private alerts, internal notes, and restricted resources never leak
        // into workflow outputs.
        let audience_props = ReadAudience::of_project(project_uuid).read_props();
        Arc::new(
            PgClickHouseToolExecutor::new(
                self.pool.clone(),
                self.clickhouse.clone(),
                ToolCallerContext {
                    project_id: project_uuid,
                    user_id: None,
                    ai_run_id: None,
                    allow_mutations: false,
                    shared_report_of: Some(Uuid::nil()),
                },
            )
            .with_viewer_resource_access(Arc::clone(&self.service), audience_props),
        )
    }

    async fn run_agentic(
        &self,
        project_uuid: Uuid,
        request: AiGenerateTextRequest,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        let mut call_ctx = ProjectLlmCallContext::new(project_uuid, WORKFLOW_AI_FEATURE);
        // Workflow prompts may contain data with narrower ACLs than LlmLog.
        call_ctx.store_content_previews = false;
        let llm_backend = Arc::new(ProjectLlmBackend::new(Arc::clone(&self.llm), call_ctx));
        let observability = self.build_observability_executor(project_uuid);
        let runner = AgenticStepRunner::new(
            Arc::clone(&llm_backend) as Arc<dyn LlmCompletionBackend>,
            observability,
        )
        .with_run_limits_source(Arc::new(
            PgAiRunLimitsReader::new(self.pool.clone())
                .with_dashboard_url(Some(self.dashboard_url.clone())),
        ));

        let has_schema = request.output_schema.is_some();
        let is_multi_turn_or_structured = request.enable_observability_toolbox || has_schema;
        let mut req = AgenticStepRunRequest::new(
            project_uuid.to_string(),
            WORKFLOW_AI_FEATURE,
            vec![
                LLMMessage::system(request.system_prompt),
                LLMMessage::user(request.user_prompt),
            ],
            ProjectLlmBackend::request_provider_config(),
        );
        req.temperature = Some(request.temperature);
        req.max_tokens = request.max_output_tokens;
        req.request_timeout_in_ms = Some(request.timeout_ms);
        // Single attempt so ambiguous network failures never duplicate billed completions.
        req.request_retries = Some(0);
        req.protect_request_parameters = true;
        req.enable_observability_toolbox = request.enable_observability_toolbox;
        if request.enable_observability_toolbox {
            req.max_steps = Some(request.max_steps.clamp(1, MAX_WORKFLOW_AI_STEPS));
            req.max_tool_calls = Some(WORKFLOW_AI_MAX_TOOL_CALLS);
            req.max_total_tokens = Some(WORKFLOW_AI_MAX_TOTAL_TOKENS);
        }
        if let Some(schema) = request.output_schema {
            req.output_schema = Some(schema);
            req.max_schema_repair_attempts = Some(1);
        }
        if is_multi_turn_or_structured {
            req.max_wall_clock_ms = Some(request.timeout_ms);
        }
        req.step_kind_label = Some("workflow AI step".to_string());

        let run_result = runner
            .run(&req)
            .await
            .map_err(|e| WorkflowError::BadData(e.to_string()))?;
        if !run_result.success {
            return Err(WorkflowError::BadData(
                run_result
                    .error_message
                    .unwrap_or_else(|| "AI generation failed.".to_string()),
            ));
        }

        let model_name = if run_result.model_name.trim().is_empty() {
            "unknown".to_string()
        } else {
            run_result.model_name
        };

        Ok(AiGenerateTextResult {
            content: run_result.content,
            structured_output: run_result.structured_output,
            provider_name: llm_backend
                .last_provider_name()
                .unwrap_or_else(|| "unknown".to_string()),
            model_name,
            total_tokens: run_result.total_tokens,
            completion_tokens: run_result.completion_tokens,
            tool_calls: run_result.tool_call_count,
            steps_used: run_result.llm_call_count,
            llm_log_id: llm_backend
                .last_llm_log_id()
                .map(|id| id.to_string())
                .unwrap_or_default(),
        })
    }
}

#[async_trait]
impl AiTextBackend for PgWorkflowAiBackend {
    async fn generate(
        &self,
        request: AiGenerateTextRequest,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        let project_uuid = Uuid::parse_str(request.project_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid projectId: {}", request.project_id))
        })?;

        self.llm
            .assert_project_ai_enabled(project_uuid)
            .await
            .map_err(|e| WorkflowError::BadData(e.to_string()))?;

        let permit = self
            .semaphore
            .acquire_permit(PermitRequest {
                namespace: WORKFLOW_AI_SEMAPHORE_NAMESPACE.to_string(),
                key: project_uuid.to_string(),
                limit: MAX_CONCURRENT_WORKFLOW_AI_CALLS_PER_PROJECT,
                lock_timeout: Some(Duration::from_millis(
                    request.timeout_ms.saturating_add(5_000),
                )),
                acquire_timeout: Some(Duration::from_millis(250)),
                acquire_attempts_limit: Some(1),
                retry_interval: Some(Duration::from_millis(50)),
                on_lock_lost: None,
            })
            .await
            .map_err(|_| WorkflowError::BadData(WORKFLOW_AI_CONCURRENCY_ERROR.to_string()))?;

        let result = self.run_agentic(project_uuid, request).await;

        if let Err(err) = self.semaphore.release_permit(&permit).await {
            tracing::warn!(
                %project_uuid,
                %err,
                "Workflow AI: failed to release concurrency permit"
            );
        }

        result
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
    use super::{
        build_irc_tls_connector, build_smtp_ssrf_policy, build_webhook_ssrf_policy,
        PgClickHouseHealthReader, PgWorkflowAiBackend, PgWorkflowOnCallPageBackend,
        PgWorkflowRunbookBackend, MAX_CONCURRENT_WORKFLOW_AI_CALLS_PER_PROJECT,
        WORKFLOW_AI_CONCURRENCY_ERROR, WORKFLOW_AI_SEMAPHORE_NAMESPACE,
    };
    use crate::datastores::Datastores;
    use async_trait::async_trait;
    use ou_ai::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
    use ou_ai::llm::{LLMToolCall, StopReason};
    use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
    use ou_ai::store::{LlmLogRecord, LlmLogStatus};
    use ou_cache::redis_semaphore::{PermitRequest, Semaphore};
    use ou_config::EnvSource;
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_domain_incidents::escalation::EscalationEngine;
    use ou_domain_incidents::pg::PgOnCallStore;
    use ou_domain_incidents::state::{
        DispatchedNotification, OnCallStore, RecordingNotificationDispatcher, SystemClock,
    };
    use ou_workflow::{
        AiGenerateTextRequest, AiTextBackend, OnCallPageAbout, OnCallPageAs, OnCallPageBackend,
        OnCallPageRequest, PageTargetKind, ProductionHealthQuery, ProductionHealthReader,
        RunbookStartBackend, RunbookStartRequest, WorkflowError,
    };
    use parking_lot::Mutex;
    use serde_json::{json, Map, Value};
    use sqlx::PgPool;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::time::Duration;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const ADA: &str = "22222222-2222-4222-8222-222222222222";
    const TEAM: &str = "33333333-3333-4333-8333-333333333333";
    const ALERT: &str = "44444444-4444-4444-8444-444444444444";
    const WORKFLOW: &str = "55555555-5555-4555-8555-555555555555";

    /// A project with Ada in a team of it, an alert, and the workflow "Page on-call".
    async fn seed(pool: &PgPool) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{ADA}', 'Ada Lovelace', 'ada@example.com', 'ada-1', 1, 'System', now(), now());
               INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{PROJECT}', 'Acme', 'acme-1', 1, 'System', now(), now());
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{TEAM}', '{PROJECT}', 'SRE', 'sre-1', 1, 'System', now(), now());
               INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{TEAM}', '{PROJECT}', '{ADA}', true, now(), 1, 'System', now(), now());
               INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('66666666-6666-4666-8666-666666666666', '{PROJECT}', 'Created', '#dc2626', 1, true, 1, 'System', now(), now());
               INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('77777777-7777-4777-8777-777777777777', '{PROJECT}', 'Critical', 'critical-1', '#dc2626', 1, 1, 'System', now(), now());
               INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{ALERT}', '{PROJECT}', 'Disk full', '66666666-6666-4666-8666-666666666666', '77777777-7777-4777-8777-777777777777', 1, 'System', now(), now());
               INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{WORKFLOW}', '{PROJECT}', 'Page on-call', 'page-on-call-1', 1, 'System', now(), now());"#
        )))
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The backend over `pool`, paging through a dispatcher that writes each page's
    /// notification on it.
    fn backend(
        pool: &PgPool,
    ) -> (
        PgWorkflowOnCallPageBackend,
        Arc<RecordingNotificationDispatcher>,
    ) {
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let store: Arc<dyn OnCallStore> =
            Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None));
        let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(Arc::clone(
            &store,
        )));
        let pager = EscalationEngine::new(store, dispatcher.clone(), Arc::new(SystemClock));
        (
            PgWorkflowOnCallPageBackend::new(pool.clone(), service, Arc::new(pager)),
            dispatcher,
        )
    }

    fn page_about_the_alert(
        kind: PageTargetKind,
        ids: &[&str],
        emails: &[&str],
    ) -> OnCallPageRequest {
        OnCallPageRequest {
            project_id: PROJECT.to_string(),
            workflow_id: WORKFLOW.to_string(),
            target_kind: kind,
            target_ids: ids.iter().map(|id| (*id).to_string()).collect(),
            target_emails: emails.iter().map(|email| (*email).to_string()).collect(),
            unreadable_targets: Vec::new(),
            about: OnCallPageAbout::Alert {
                alert_id: ALERT.to_string(),
            },
            page_as: OnCallPageAs::Responders,
        }
    }

    /// A workflow's Page Users step pages its person directly (#15893): a run of the workflow
    /// with no policy, the person's line, and their page naming that line, handed to the
    /// dispatcher that reaches them through their notification rules.
    #[tokio::test]
    async fn a_page_users_step_pages_its_person_through_a_run_with_its_line() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        seed(&pool).await?;
        let (backend, dispatcher) = backend(&pool);
        let result = backend
            .page(page_about_the_alert(
                PageTargetKind::Users,
                &[],
                &["ADA@example.com"],
            ))
            .await?;
        assert!(result.succeeded, "{result:?}");
        assert_eq!(
            result.summary,
            "Paged Ada Lovelace about alert \"Disk full\"."
        );
        assert_eq!(
            result
                .paged_users
                .iter()
                .map(|person| person.user_id.as_str())
                .collect::<Vec<_>>(),
            vec![ADA]
        );
        assert_eq!(result.alert_id.as_deref(), Some(ALERT));

        let (run_id, policy, status, message, workflow, workflow_name): (
            Uuid,
            Option<Uuid>,
            String,
            String,
            Option<Uuid>,
            Option<String>,
        ) = sqlx::query_as(
            r#"SELECT "_id", "onCallDutyPolicyId", "status", "statusMessage",
                   "triggeredByWorkflowId", "triggeredByWorkflowName"
               FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByAlertId" = $1::uuid"#,
        )
        .bind(ALERT)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            (
                policy,
                status.as_str(),
                message.as_str(),
                workflow,
                workflow_name.as_deref()
            ),
            (
                None,
                "Executing",
                "1 person was paged.",
                Some(Uuid::parse_str(WORKFLOW)?),
                Some("Page on-call")
            )
        );
        // Her page names her line, which says the page went out, and carries its notification.
        let (line_status, notifications): (String, i64) = sqlx::query_as(
            r#"SELECT t."status",
                   (SELECT COUNT(*) FROM "UserOnCallLogTimeline" n WHERE n."userNotificationLogId" = u."_id")
               FROM "UserOnCallLog" u
               JOIN "OnCallDutyPolicyExecutionLogTimeline" t
                 ON t."_id" = u."onCallDutyPolicyExecutionLogTimelineId"
               WHERE u."onCallDutyPolicyExecutionLogId" = $1 AND u."userId" = $2::uuid
                 AND t."alertSentToUserId" = $2::uuid"#,
        )
        .bind(run_id)
        .bind(ADA)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            (line_status.as_str(), notifications),
            ("Notification Sent", 1)
        );
        assert_eq!(
            dispatcher.sent(),
            vec![DispatchedNotification {
                kind: "page".to_string(),
                project_id: PROJECT.to_string(),
                target_id: ADA.to_string(),
                message: format!("[{run_id}] Disk full"),
            }]
        );
        Ok(())
    }

    /// A team that is not the project's pages nobody, and writes no run; a page that could not
    /// be written is the step's error, never a page that went out (#15893).
    #[tokio::test]
    async fn a_page_that_reaches_nobody_or_fails_to_be_written_says_so() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        seed(&pool).await?;
        let (backend, _) = backend(&pool);
        let elsewhere = Uuid::new_v4().to_string();
        let result = backend
            .page(page_about_the_alert(
                PageTargetKind::Teams,
                &[&elsewhere],
                &[],
            ))
            .await?;
        assert!(!result.succeeded);
        assert_eq!(
            result.error.as_deref(),
            Some("Nobody was paged about alert \"Disk full\".")
        );
        let runs: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog""#)
                .fetch_one(&pool)
                .await?;
        assert_eq!(runs, 0);

        sqlx::raw_sql(
            r#"CREATE FUNCTION refuse_pages() RETURNS trigger AS $$
               BEGIN RAISE EXCEPTION 'pages are refused'; END $$ LANGUAGE plpgsql;
               CREATE TRIGGER refuse_pages BEFORE INSERT ON "UserOnCallLog"
               FOR EACH ROW EXECUTE FUNCTION refuse_pages();"#,
        )
        .execute(&pool)
        .await?;
        let refused = backend
            .page(page_about_the_alert(PageTargetKind::Teams, &[TEAM], &[]))
            .await;
        assert!(
            matches!(
                &refused,
                Err(WorkflowError::Internal(message))
                    if message == "Nobody was paged about alert \"Disk full\": the page could not be sent."
            ),
            "{refused:?}"
        );
        let status: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByAlertId" = $1::uuid"#,
        )
        .bind(ALERT)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, "Error");
        Ok(())
    }

    /// Workflows reach private addresses only with `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true`, exactly
    /// as written, as in Node (`PrivateNetworkWebhookConfig`): a near miss keeps them shut.
    #[test]
    fn only_true_as_written_opens_private_addresses_to_workflows() {
        let policy = |value: &str| {
            let env = EnvSource::from_pairs([("ALLOW_PRIVATE_NETWORK_WEBHOOKS", value)]);
            build_webhook_ssrf_policy(&env).allow_private_networks
        };
        assert!(policy("true"));
        for near_miss in ["TRUE", "True", "1", "yes", "on", "false"] {
            assert!(!policy(near_miss), "{near_miss:?}");
        }
        assert!(!build_webhook_ssrf_policy(&EnvSource::new()).allow_private_networks);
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
        let policy = build_webhook_ssrf_policy(&EnvSource::from_pairs([(
            "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
            "10.0.0.0/8,hooks.internal",
        )]));
        assert_eq!(policy.allowlist.len(), 2);
    }

    #[tokio::test]
    async fn page_backend_handles_new_alert_incidents_policies_schedules_and_errors() -> TestResult
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        seed(&pool).await?;
        let (backend, _) = backend(&pool);
        assert!(format!("{backend:?}").contains("PgWorkflowOnCallPageBackend"));

        // Invalid project_id
        let bad_proj = backend
            .page(OnCallPageRequest {
                project_id: "not-a-uuid".into(),
                ..page_about_the_alert(PageTargetKind::Users, &[], &[])
            })
            .await;
        assert!(matches!(bad_proj, Err(WorkflowError::BadData(_))));

        // Invalid & missing Alert / Incident
        let bad_alert = backend
            .page(OnCallPageRequest {
                about: OnCallPageAbout::Alert {
                    alert_id: "bad-uuid".into(),
                },
                ..page_about_the_alert(PageTargetKind::Users, &[], &[])
            })
            .await;
        assert!(matches!(bad_alert, Err(WorkflowError::BadData(_))));
        let missing_alert = backend
            .page(OnCallPageRequest {
                about: OnCallPageAbout::Alert {
                    alert_id: Uuid::new_v4().to_string(),
                },
                ..page_about_the_alert(PageTargetKind::Users, &[], &[])
            })
            .await?;
        assert!(!missing_alert.succeeded);
        assert!(missing_alert
            .error
            .as_deref()
            .is_some_and(|e| e.contains("was not found")));

        let bad_inc = backend
            .page(OnCallPageRequest {
                about: OnCallPageAbout::Incident {
                    incident_id: "bad-uuid".into(),
                },
                ..page_about_the_alert(PageTargetKind::Users, &[], &[])
            })
            .await;
        assert!(matches!(bad_inc, Err(WorkflowError::BadData(_))));
        let missing_inc = backend
            .page(OnCallPageRequest {
                about: OnCallPageAbout::Incident {
                    incident_id: Uuid::new_v4().to_string(),
                },
                ..page_about_the_alert(PageTargetKind::Users, &[], &[])
            })
            .await?;
        assert!(!missing_inc.succeeded);

        // Seed Incident, 2 OnCallDutyPolicies, and an OnCallDutyPolicySchedule
        let inc_state = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();
        let inc_id = Uuid::new_v4();
        let pol_1 = Uuid::new_v4();
        let pol_2 = Uuid::new_v4();
        let sched_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2::uuid, 'Open', 'wf-open', '#dc2626', 1)"#,
        )
        .bind(inc_state)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2::uuid, 'Sev1', 'wf-sev1', '#dc2626', 1)"#,
        )
        .bind(inc_sev)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2::uuid, 'API Down', 'api-down', $3, $4)"#,
        )
        .bind(inc_id)
        .bind(PROJECT)
        .bind(inc_state)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2::uuid, 'Primary', 'wf-prim'), ($3, 1, $2::uuid, 'Secondary', 'wf-sec')"#,
        )
        .bind(pol_1)
        .bind(PROJECT)
        .bind(pol_2)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2::uuid, 'SRE Rota', 'wf-sre-rota')"#,
        )
        .bind(sched_id)
        .bind(PROJECT)
        .execute(&pool)
        .await?;

        // 1. Page 0 matching policies -> failed result
        let none_pol = backend
            .page(OnCallPageRequest {
                target_kind: PageTargetKind::OnCallPolicies,
                target_ids: vec![Uuid::new_v4().to_string()],
                about: OnCallPageAbout::Incident {
                    incident_id: inc_id.to_string(),
                },
                ..page_about_the_alert(PageTargetKind::OnCallPolicies, &[], &[])
            })
            .await?;
        assert!(!none_pol.succeeded);

        // 2. Page 1 policy as Responders about Incident
        let one_pol = backend
            .page(OnCallPageRequest {
                target_kind: PageTargetKind::OnCallPolicies,
                target_ids: vec![pol_1.to_string()],
                about: OnCallPageAbout::Incident {
                    incident_id: inc_id.to_string(),
                },
                ..page_about_the_alert(PageTargetKind::OnCallPolicies, &[], &[])
            })
            .await?;
        assert!(one_pol.succeeded, "{one_pol:?}");
        assert!(one_pol.summary.contains("Started on-call policy Primary"));
        assert_eq!(
            one_pol.incident_id.as_deref(),
            Some(inc_id.to_string().as_str())
        );

        // 3. Page 2 policies as Observers about NewAlert (resolving severity by name)
        let new_alert_by_name = backend
            .page(OnCallPageRequest {
                target_kind: PageTargetKind::OnCallPolicies,
                target_ids: vec![pol_1.to_string(), pol_2.to_string()],
                about: OnCallPageAbout::NewAlert {
                    title: "CPU spike".into(),
                    message: Some("CPU at 99%".into()),
                    alert_severity: Some("Critical".into()),
                },
                page_as: OnCallPageAs::Observers,
                ..page_about_the_alert(PageTargetKind::OnCallPolicies, &[], &[])
            })
            .await?;
        assert!(new_alert_by_name.succeeded, "{new_alert_by_name:?}");
        assert!(new_alert_by_name.summary.contains("policies"));
        assert!(new_alert_by_name.summary.contains("as observers"));
        assert!(new_alert_by_name.alert_id.is_some());

        // 4. NewAlert with explicit severity UUID & default severity fallback + OnCallSchedules target
        let new_alert_sched = backend
            .page(OnCallPageRequest {
                target_kind: PageTargetKind::OnCallSchedules,
                target_ids: vec![sched_id.to_string()],
                about: OnCallPageAbout::NewAlert {
                    title: "Memory spike".into(),
                    message: None,
                    alert_severity: Some("77777777-7777-4777-8777-777777777777".into()),
                },
                ..page_about_the_alert(PageTargetKind::OnCallSchedules, &[], &[])
            })
            .await?;
        assert!(!new_alert_sched.succeeded);
        assert!(new_alert_sched.alert_id.is_some());

        let new_alert_default_sev = backend
            .page(OnCallPageRequest {
                target_kind: PageTargetKind::Users,
                target_ids: vec![ADA.to_string()],
                target_emails: Vec::new(),
                about: OnCallPageAbout::NewAlert {
                    title: "Default sev alert".into(),
                    message: None,
                    alert_severity: None,
                },
                ..page_about_the_alert(PageTargetKind::Users, &[], &[])
            })
            .await?;
        assert!(new_alert_default_sev.succeeded, "{new_alert_default_sev:?}");
        Ok(())
    }

    #[tokio::test]
    async fn runbook_health_and_ai_backends_execute_against_pg_and_clickhouse() -> TestResult {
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

        // 3. PgWorkflowAiBackend
        let env = EnvSource::from_pairs([
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "55433"),
            ("DATABASE_USERNAME", "postgres"),
            ("DATABASE_PASSWORD", "postgres"),
            ("DATABASE_NAME", "postgres"),
            ("CLICKHOUSE_HOST", "127.0.0.1"),
            ("CLICKHOUSE_PORT", "58123"),
            ("CLICKHOUSE_USER", "default"),
            ("CLICKHOUSE_PASSWORD", "password"),
            ("BLOB_STORE_BACKEND", "memory"),
        ]);
        let ds = Datastores::connect(&env, Duration::from_secs(5)).await?;
        let app_cfg = ou_config::AppConfig::from_env(&env, None, None)?;
        let edition = crate::edition::decide(&env, None)?;
        let database = crate::database::AppDatabase::new(&env, &ds)?;
        let ai_backend = PgWorkflowAiBackend::new(&ds, &database, &app_cfg, &env, &edition, None);
        assert!(format!("{ai_backend:?}").contains("PgWorkflowAiBackend"));
        assert!(matches!(
            ai_backend
                .generate(AiGenerateTextRequest {
                    project_id: "bad-uuid".into(),
                    system_prompt: "sys".into(),
                    user_prompt: "hi".into(),
                    temperature: 0.2,
                    max_output_tokens: 100,
                    enable_observability_toolbox: false,
                    max_steps: 1,
                    output_schema: None,
                    timeout_ms: 1000,
                })
                .await,
            Err(WorkflowError::BadData(_))
        ));
        // Valid project with no configured LLM provider returns BadData cleanly
        assert!(matches!(
            ai_backend
                .generate(AiGenerateTextRequest {
                    project_id: PROJECT.into(),
                    system_prompt: "sys".into(),
                    user_prompt: "hi".into(),
                    temperature: 0.2,
                    max_output_tokens: 100,
                    enable_observability_toolbox: false,
                    max_steps: 1,
                    output_schema: None,
                    timeout_ms: 1000,
                })
                .await,
            Err(WorkflowError::BadData(_))
        ));

        // 4. ProjectTable::noun + PgWorkflowRunbookBackend invalid/missing errors
        assert_eq!(super::ProjectTable::Team.noun(), "Team");
        assert_eq!(
            super::ProjectTable::OnCallSchedule.noun(),
            "On-call schedule"
        );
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
        ds.postgres.close().await;
        Ok(())
    }

    #[derive(Debug)]
    struct ScriptedWorkflowLlm {
        responses: Mutex<VecDeque<AiLogResponse>>,
        seen: Mutex<Vec<AiLogRequest>>,
    }

    impl ScriptedWorkflowLlm {
        fn new(responses: Vec<AiLogResponse>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                seen: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl ProjectLlm for ScriptedWorkflowLlm {
        async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
            Ok(())
        }

        async fn execute_with_logging(
            &self,
            request: AiLogRequest,
        ) -> Result<AiLogResponse, DbError> {
            self.seen.lock().push(request);
            self.responses
                .lock()
                .pop_front()
                .ok_or_else(|| DbError::BadData("no scripted LLM response left".to_string()))
        }
    }

    #[derive(Debug)]
    struct RecordingWorkflowObs {
        calls: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl ObservabilityToolExecutor for RecordingWorkflowObs {
        async fn execute_observability_tool(
            &self,
            project_id: &str,
            tool_name: &str,
            _arguments: &Map<String, Value>,
        ) -> Result<ToolExecutionOutcome, String> {
            self.calls
                .lock()
                .push((project_id.to_string(), tool_name.to_string()));
            Ok(ToolExecutionOutcome {
                success: true,
                text: json!({ "incidents": [{ "id": "inc-1", "title": "API 500 spike" }] })
                    .to_string(),
                row_count: Some(1),
                error_message: None,
            })
        }
    }

    fn scripted_answer(
        project_id: Uuid,
        content: &str,
        tool_calls: Option<Vec<LLMToolCall>>,
        tokens: i64,
    ) -> AiLogResponse {
        let mut log = LlmLogRecord::new(project_id, LlmLogStatus::Success);
        log.total_tokens = tokens;
        log.completion_tokens = tokens / 4;
        log.model_name = Some("gpt-workflow-test".to_string());
        log.llm_provider_name = Some("OpenAI".to_string());
        AiLogResponse {
            content: content.to_string(),
            tool_calls,
            stop_reason: Some(StopReason::Stop),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        }
    }

    #[tokio::test]
    async fn workflow_ai_backend_runs_agentic_toolbox_schema_repair_and_concurrency_cap(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let project_id = Uuid::new_v4();

        // 1. Multi-step Observability Toolbox loop: tool call on turn 1, final summary on turn 2.
        let tool_call = LLMToolCall {
            id: "call_1".to_string(),
            name: "query_incidents".to_string(),
            arguments: Map::from_iter([("limit".to_string(), json!(5))]),
            arguments_parse_error: None,
        };
        let final_log = scripted_answer(project_id, "Found API 500 spike.", None, 200);
        let expected_log_id = final_log.llm_log_id.to_string();
        let llm = Arc::new(ScriptedWorkflowLlm::new(vec![
            scripted_answer(project_id, "", Some(vec![tool_call]), 120),
            final_log,
        ]));
        let obs = Arc::new(RecordingWorkflowObs {
            calls: Mutex::new(Vec::new()),
        });
        let sem = Semaphore::in_process();
        let backend = PgWorkflowAiBackend {
            pool: pool.clone(),
            service: Arc::clone(&service),
            clickhouse: None,
            llm: Arc::clone(&llm) as Arc<dyn ProjectLlm>,
            semaphore: sem.clone(),
            dashboard_url: "https://app.example.com/dashboard".to_string(),
            observability_override: Some(Arc::clone(&obs) as Arc<dyn ObservabilityToolExecutor>),
        };
        let res = backend
            .generate(AiGenerateTextRequest {
                project_id: project_id.to_string(),
                system_prompt: "You are a workflow helper.".into(),
                user_prompt: "Check active incidents.".into(),
                temperature: 0.2,
                max_output_tokens: 500,
                enable_observability_toolbox: true,
                max_steps: 5,
                output_schema: None,
                timeout_ms: 15_000,
            })
            .await?;
        assert_eq!(res.content, "Found API 500 spike.");
        assert_eq!(res.steps_used, 2);
        assert_eq!(res.tool_calls, 1);
        assert_eq!(res.total_tokens, 320);
        assert_eq!(res.provider_name, "OpenAI");
        assert_eq!(res.model_name, "gpt-workflow-test");
        assert_eq!(res.llm_log_id, expected_log_id);
        assert_eq!(
            obs.calls.lock().as_slice(),
            &[(project_id.to_string(), "query_incidents".to_string())]
        );
        {
            let seen = llm.seen.lock();
            assert_eq!(seen.len(), 2);
            assert!(!seen[0].store_content_previews);
            assert_eq!(seen[0].request_retries, Some(0));
            assert!(seen[0].tools.as_ref().is_some_and(|t| !t.is_empty()));
        }

        // 2. Structured output_schema + repair turn: invalid JSON turn 1 -> valid JSON turn 2.
        let llm_schema = Arc::new(ScriptedWorkflowLlm::new(vec![
            scripted_answer(project_id, "not valid json at all", None, 80),
            scripted_answer(project_id, r#"{"severity":"high"}"#, None, 80),
        ]));
        let schema_backend = PgWorkflowAiBackend {
            pool: pool.clone(),
            service: Arc::clone(&service),
            clickhouse: None,
            llm: llm_schema as Arc<dyn ProjectLlm>,
            semaphore: sem.clone(),
            dashboard_url: "https://app.example.com/dashboard".to_string(),
            observability_override: Some(Arc::clone(&obs) as Arc<dyn ObservabilityToolExecutor>),
        };
        let schema_res = schema_backend
            .generate(AiGenerateTextRequest {
                project_id: project_id.to_string(),
                system_prompt: "Classify severity.".into(),
                user_prompt: "DB is down.".into(),
                temperature: 0.0,
                max_output_tokens: 256,
                enable_observability_toolbox: false,
                max_steps: 1,
                output_schema: Some(json!({
                    "type": "object",
                    "required": ["severity"],
                    "properties": { "severity": { "type": "string" } }
                })),
                timeout_ms: 15_000,
            })
            .await?;
        assert_eq!(
            schema_res.structured_output,
            Some(json!({ "severity": "high" }))
        );
        assert_eq!(schema_res.steps_used, 2);

        // 3. Per-project concurrency semaphore cap (`workflow-ai`, cap 3): holding 3 permits blocks
        //    a 4th call with `WORKFLOW_AI_CONCURRENCY_ERROR`, and releasing one unblocks it.
        let mut held_permits = Vec::new();
        for _ in 0..MAX_CONCURRENT_WORKFLOW_AI_CALLS_PER_PROJECT {
            let p = sem
                .acquire_permit(PermitRequest::new(
                    WORKFLOW_AI_SEMAPHORE_NAMESPACE,
                    project_id.to_string(),
                    MAX_CONCURRENT_WORKFLOW_AI_CALLS_PER_PROJECT,
                ))
                .await?;
            held_permits.push(p);
        }
        let llm_cap = Arc::new(ScriptedWorkflowLlm::new(vec![scripted_answer(
            project_id, "ok", None, 40,
        )]));
        let cap_backend = PgWorkflowAiBackend {
            pool,
            service,
            clickhouse: None,
            llm: llm_cap as Arc<dyn ProjectLlm>,
            semaphore: sem.clone(),
            dashboard_url: "https://app.example.com/dashboard".to_string(),
            observability_override: Some(obs as Arc<dyn ObservabilityToolExecutor>),
        };
        let blocked = cap_backend
            .generate(AiGenerateTextRequest {
                project_id: project_id.to_string(),
                system_prompt: "sys".into(),
                user_prompt: "hi".into(),
                temperature: 0.2,
                max_output_tokens: 64,
                enable_observability_toolbox: false,
                max_steps: 1,
                output_schema: None,
                timeout_ms: 5_000,
            })
            .await;
        match blocked {
            Err(WorkflowError::BadData(msg)) => assert_eq!(msg, WORKFLOW_AI_CONCURRENCY_ERROR),
            other => return Err(format!("expected concurrency refusal, got {other:?}").into()),
        }
        if let Some(first) = held_permits.pop() {
            sem.release_permit(&first).await?;
        }
        let unblocked = cap_backend
            .generate(AiGenerateTextRequest {
                project_id: project_id.to_string(),
                system_prompt: "sys".into(),
                user_prompt: "hi".into(),
                temperature: 0.2,
                max_output_tokens: 64,
                enable_observability_toolbox: false,
                max_steps: 1,
                output_schema: None,
                timeout_ms: 5_000,
            })
            .await?;
        assert_eq!(unblocked.content, "ok");
        for p in held_permits {
            sem.release_permit(&p).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "workflow_error_tests.rs"]
mod workflow_error_tests;
