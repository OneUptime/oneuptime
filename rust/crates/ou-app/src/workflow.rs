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
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::llm::{LLMClient, LLMMessage};
use ou_ai::service::{AiLogRequest, AiService, ProjectLlm};
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::LlmCompletionBackend;
use ou_base_api::AuthResolver;
use ou_cache::redis_semaphore::Semaphore;
use ou_config::{AppConfig, EnvSource};
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageRequest, DirectPageTargets, DirectPageWorkflow, EscalationEngine,
};
use ou_domain_incidents::policy_runs::jobs::paging_engine;
use ou_domain_incidents::state::DomainError;
use ou_http_kit::{AllowlistEntry, SsrfPolicy, TrustRoots};
use ou_jobs::PgJobQueue;
use ou_runbook::{PgRunbookQueueDispatcher, QueuedRunbookJob, RunbookQueueDispatcher};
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
        pool.clone(),
        database.service(),
        datastores,
        env,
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
    let runbook_backend = Arc::new(PgWorkflowRunbookBackend::new(
        pool.clone(),
        database.service(),
    ));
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
    build_parts(datastores, database, config, env, edition, None).engine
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
    let parts = build_parts(
        context.datastores,
        context.database,
        context.config,
        context.env,
        context.edition,
        Some(Arc::clone(&resolver)),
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
        }
    }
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

        let row: Option<(bool,)> = sqlx::query_as(
            "SELECT COALESCE(\"isEnabled\", true) FROM \"Runbook\" \
             WHERE \"_id\" = $1 AND \"projectId\" = $2 AND \"deletedAt\" IS NULL LIMIT 1",
        )
        .bind(runbook_uuid)
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| WorkflowError::Internal(format!("Runbook lookup failed: {e}")))?;

        let Some((is_enabled,)) = row else {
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

        let exec_table = find_table("RunbookExecution").ok_or_else(|| {
            WorkflowError::Internal("RunbookExecution table missing from schema".to_string())
        })?;
        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        data.insert(
            "runbookId".to_string(),
            Value::String(runbook_uuid.to_string()),
        );
        data.insert("status".to_string(), Value::String("Scheduled".to_string()));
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

        self.queue
            .enqueue(QueuedRunbookJob {
                runbook_execution_id: exec_uuid,
                delay: Duration::ZERO,
                idempotency_key: Some(format!("workflow-runbook:{exec_uuid}")),
                enqueued_at: Utc::now(),
            })
            .await
            .map_err(|e| {
                WorkflowError::ServiceUnavailable(format!("Could not queue runbook: {e}"))
            })?;

        Ok(RunbookStartResult {
            started: true,
            execution_id: exec_id_str,
            status: "Scheduled".to_string(),
            error: None,
        })
    }
}

/// Live `ou-ai` [`AiService`] backend for `ai-generate-text`.
struct PgWorkflowAiBackend {
    ai_service: Arc<AiService>,
}

impl fmt::Debug for PgWorkflowAiBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkflowAiBackend")
            .finish_non_exhaustive()
    }
}

impl PgWorkflowAiBackend {
    fn new(
        pool: PgPool,
        service: Arc<PgService>,
        datastores: &Datastores,
        env: &EnvSource,
    ) -> Self {
        let store = Arc::new(PgAiStore::new(pool, service));
        let counter = match datastores.cache.clone() {
            Some(valkey) => AiDailyUsageCounter::on_valkey(valkey.client().clone()),
            None => AiDailyUsageCounter::without_valkey(),
        };
        let guard = RechargeGuard::new(datastores.cache_backend(), datastores.distributed_lock());
        let billing_enabled = crate::billing_enabled(env);
        let usage = AiUsage::new(
            store.clone(),
            store.clone(),
            store.clone(),
            counter,
            billing_enabled,
        );
        let billing = AiBilling::new(store.clone(), guard, billing_enabled, None)
            .with_atomic_cache(datastores.atomic_cache());
        let llm: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
        let ai_service = Arc::new(AiService::new(
            store.clone(),
            store.clone(),
            store,
            usage,
            billing,
            llm,
        ));
        Self { ai_service }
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

        let mut ai_req = AiLogRequest::new(
            project_uuid,
            "Workflow AI",
            vec![
                LLMMessage::system(request.system_prompt),
                LLMMessage::user(request.user_prompt),
            ],
        );
        ai_req.temperature = Some(request.temperature);
        ai_req.max_tokens = Some(request.max_output_tokens);
        ai_req.request_timeout_in_ms = Some(request.timeout_ms);
        ai_req.request_retries = Some(0);
        ai_req.protect_request_parameters = true;
        ai_req.store_content_previews = false;
        ai_req.store_error_details = false;

        let resp = self
            .ai_service
            .execute_with_logging(ai_req)
            .await
            .map_err(|e| WorkflowError::BadData(e.to_string()))?;

        let tool_calls = resp.tool_calls.as_ref().map(Vec::len).unwrap_or(0) as u64;
        Ok(AiGenerateTextResult {
            content: resp.content,
            structured_output: None,
            provider_name: resp
                .llm_log
                .llm_provider_name
                .or(resp.llm_log.llm_type)
                .unwrap_or_else(|| "unknown".to_string()),
            model_name: resp
                .llm_log
                .model_name
                .unwrap_or_else(|| "unknown".to_string()),
            total_tokens: u64::try_from(resp.llm_log.total_tokens.max(0)).unwrap_or(0),
            completion_tokens: u64::try_from(resp.llm_log.completion_tokens.max(0)).unwrap_or(0),
            tool_calls,
            steps_used: 1,
            llm_log_id: resp.llm_log_id.to_string(),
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
                 FROM SpanItem \
                 WHERE projectId = ",
            )
            .push_param(ChParamType::String, project_id)
            .push_sql(" AND serviceId = ")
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
                "SELECT count() AS exception_count FROM ExceptionInstance \
                 WHERE projectId = ",
            )
            .push_param(ChParamType::String, project_id)
            .push_sql(" AND serviceId = ")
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
                 AND COALESCE(m.\"disableActiveMonitoring\", false) = false \
                 AND EXISTS (SELECT 1 FROM \"ServiceMonitor\" sm \
                             WHERE sm.\"monitorId\" = m.\"_id\" AND sm.\"serviceId\" = $2) \
                 LIMIT 100",
            )
            .bind(project_uuid)
            .bind(service_uuid)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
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
            let rows: Vec<(String, Option<f64>, Option<bool>)> = sqlx::query_as(
                "SELECT \"name\", \"currentBurnRate\", \"isDeploymentFrozen\" \
                 FROM \"ServiceLevelObjective\" \
                 WHERE \"projectId\" = $1 AND \"serviceId\" = $2 AND \"deletedAt\" IS NULL \
                 LIMIT 100",
            )
            .bind(project_uuid)
            .bind(service_uuid)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
            for (name, burn_rate, frozen) in rows {
                slos.push(SloObservation {
                    name,
                    burn_rate: burn_rate.unwrap_or(0.0),
                    deployment_frozen: frozen.unwrap_or(false),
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
    use super::{build_irc_tls_connector, build_webhook_ssrf_policy, PgWorkflowOnCallPageBackend};
    use ou_config::EnvSource;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_domain_incidents::escalation::EscalationEngine;
    use ou_domain_incidents::pg::PgOnCallStore;
    use ou_domain_incidents::state::{
        DispatchedNotification, OnCallStore, RecordingNotificationDispatcher, SystemClock,
    };
    use ou_workflow::{
        OnCallPageAbout, OnCallPageAs, OnCallPageBackend, OnCallPageRequest, PageTargetKind,
        WorkflowError,
    };
    use sqlx::PgPool;
    use std::sync::Arc;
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
}
