//! The workflows, their variables and their runs on Node's tables - `Workflow`,
//! `WorkflowVariable` and `WorkflowLog` - read and written through `PgService` as OneUptime
//! itself, as Node's runner reads and writes them: [`PgWorkflowStore`].
//!
//! A workflow's graph is the builder's (React Flow's), read as Node's runner reads it
//! (`RunWorkflow.makeRunStack`): a placeholder node is no step; a step is named by its own id
//! (`data.id`), runs the component `data.metadataId` with `data.arguments`, and is the
//! trigger when it is a trigger component's node; an edge leaves its source's `sourceHandle`
//! port for its target. What a workflow runs as is read with its custom role's name and the
//! rows the role gives a workflow (`run_as::read_role`): every permission but those scoped to
//! what their holder owns, each with the labels it is limited to.
//!
//! A webhook or incoming email key is kept encrypted, so a workflow is found by the key's
//! lookup hash, under the current `ENCRYPTION_SECRET` or the previous one, and the key it
//! holds is then compared with the one presented; a key kept as it was written, before keys
//! were encrypted, is found by itself (`DatabaseService.findOneByPresentedKey`).
//!
//! Not as Node: a dry run is kept as any other run (the table has no column for it); and a step
//! trace Node wrote in a shape this crate does not read is read as none.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_base_api::{AuthResolver, ProjectPlan, SubscriptionPlan};
use ou_config::js_json;
use ou_db_pg::{
    find_table, DbError, FindBy, InteractionProps, PgRow, PgService, PlanType, UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::{storable_json, storable_text};
use ou_workers::executors::workflow_failing::{note_end_of_run, RunEnd};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::StepSampleRun;
use crate::engine::{RunByHand, WorkflowStore, HUNTRESS_ERROR_RECORD_INTERVAL_MS};
use crate::kept_schedules::{self, KeptSchedule, ScheduledWorkflow};
use crate::principal::{RunAsGrant, RunAsKind};
use crate::run_as::{self, RunAsAction};
use crate::run_queue::{
    count_30d_workflow_runs, run_again_values, runs_allowed, WorkflowQuotaCache,
    SUBSCRIPTION_UNPAID_REFUSAL,
};
use crate::run_records::RunRecordRead;
use crate::step_trace::{deserialize_step_trace, serialize_step_trace};
use crate::types::{
    WorkflowDefinition, WorkflowEdge, WorkflowError, WorkflowGraph, WorkflowLogRecord,
    WorkflowNode, WorkflowRunAs, WorkflowStatus, WorkflowVariable, WorkflowVariableType,
    WorkflowWebhookState,
};

/// The most rows of one kind a read takes (`LIMIT_MAX`, `LIMIT_PER_PROJECT`).
const LIMIT_MAX: u32 = 10_000;

/// The columns of a workflow a run reads.
const WORKFLOW_COLUMNS: [&str; 13] = [
    "_id",
    "projectId",
    "name",
    "isEnabled",
    "isArchived",
    "triggerId",
    "triggerArguments",
    "webhookSecretKey",
    "webhookSigningSecret",
    "incomingEmailSecretKey",
    "runAs",
    "runAsCustomRoleId",
    "graph",
];

/// The columns of a variable a run reads (`RunWorkflow.getVariables`), and its project.
const VARIABLE_COLUMNS: [&str; 9] = [
    "_id",
    "projectId",
    "workflowId",
    "name",
    "content",
    "isSecret",
    "variableType",
    "oauthAccessToken",
    "oauthAccessTokenExpiresAt",
];

/// The columns of a project-global `RunbookVariable` exposed under `{{global.variables.*}}`
/// (`RunWorkflow.getVariables`).
const RUNBOOK_VARIABLE_COLUMNS: [&str; 6] = [
    "_id",
    "projectId",
    "name",
    "isSecret",
    "value",
    "secretValue",
];

/// The columns of a run this crate reads.
const LOG_COLUMNS: [&str; 20] = [
    "_id",
    "projectId",
    "workflowId",
    "workflowStatus",
    "logs",
    "stepTrace",
    "triggerValues",
    "resumeData",
    "resumeAt",
    "createdAt",
    "startedAt",
    "updatedAt",
    "completedAt",
    "startedByUserId",
    "runAs",
    "runAsCustomRoleName",
    "runAsGivenByUserId",
    "runAsGivenByApiKeyId",
    "runAsGivenByApiKeyName",
    "isTestRun",
];

/// Recorded once every key kept as written is protected (`PROTECTED_AT_REST_MARKER`).
const PROTECTED_AT_REST_MARKER: &str = "ProtectPresentedKeysAtRest";

/// When a data migration was recorded as done (`PresentedKeysAtRest.EXECUTED_AT_SQL`).
const EXECUTED_AT_SQL: &str =
    "SELECT MIN(\"executedAt\") AS \"executedAt\" FROM \"DataMigrations\" \
     WHERE \"name\" = $1 AND \"executed\" = true AND \"deletedAt\" IS NULL";

/// How long what was found about keys kept as written holds (`PROTECTION_CHECK_TTL_MS`).
const PROTECTION_CHECK_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// `WorkflowVariableType.OAuth2`.
const OAUTH2_VARIABLE_TYPE: &str = "OAuth 2.0";

/// A workflow's key column: what it is named, where its lookup hash is kept, and whether it
/// holds an id (compared trimmed and in lower case).
#[derive(Debug, Clone, Copy)]
struct KeyColumn {
    column: &'static str,
    hash_column: &'static str,
    is_object_id: bool,
}

/// `webhookSecretKey`: long text.
const WEBHOOK_KEY: KeyColumn = KeyColumn {
    column: "webhookSecretKey",
    hash_column: "webhookSecretKeyHash",
    is_object_id: false,
};

/// `incomingEmailSecretKey`: an id.
const INCOMING_EMAIL_KEY: KeyColumn = KeyColumn {
    column: "incomingEmailSecretKey",
    hash_column: "incomingEmailSecretKeyHash",
    is_object_id: true,
};

/// How long a project's resolved billing plan stays cached in `PgWorkflowStore` when no
/// `AuthResolver` is attached (matching Node's 60-second `ProjectService.getCurrentPlan` cache).
const PROJECT_PLAN_CACHE_TTL: Duration = Duration::from_secs(60);

/// `ProjectBillingRefusals.noPlanYet`.
const NO_PLAN_YET_MESSAGE: &str = "This project has no plan yet, so OneUptime cannot tell what it may use. Choose a plan in Project Settings > Billing and Invoices > Billing.";

/// [`WorkflowStore`] on Node's tables (see the module).
#[derive(Clone)]
pub struct PgWorkflowStore {
    pool: PgPool,
    service: Arc<PgService>,
    secrets: Vec<String>,
    /// Whether every key kept as written is protected, and when that was found.
    protection: Arc<Mutex<Option<(bool, Instant)>>>,
    /// Optional auth/plan resolver used by `check_plan_refusal` and `resolve_project_plan`.
    auth_resolver: Option<Arc<dyn AuthResolver>>,
    /// Explicit subscription plans mapping `paymentProviderPlanId` -> `PlanType` when billing
    /// is enabled without an attached `AuthResolver` (falls back to `SUBSCRIPTION_PLAN_*` env).
    subscription_plans: Option<Vec<SubscriptionPlan>>,
    /// 60-second cache of valid project plans when resolving directly from PostgreSQL.
    plan_cache: Arc<Mutex<HashMap<String, (ProjectPlan, Instant)>>>,
    /// Optional 30-day workflow quota cache (`WORKFLOW_QUOTA_CACHE_TTL_SECONDS`, `#14693`).
    quota_cache: Option<WorkflowQuotaCache>,
}

impl std::fmt::Debug for PgWorkflowStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgWorkflowStore").finish_non_exhaustive()
    }
}

impl PgWorkflowStore {
    /// The store on `pool`, reading and writing through `service` (whose config holds the
    /// same encryption secrets), finding keys by their hashes under `encryption_secret` and,
    /// during a rotation, `previous_encryption_secret`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        let mut secrets = vec![encryption_secret.into()];
        secrets.extend(previous_encryption_secret);
        Self {
            pool,
            service,
            secrets,
            protection: Arc::new(Mutex::new(None)),
            auth_resolver: None,
            subscription_plans: None,
            plan_cache: Arc::new(Mutex::new(HashMap::new())),
            quota_cache: None,
        }
    }

    /// Attaches an [`AuthResolver`] so `check_plan_refusal` and `resolve_project_plan` use its
    /// project plan lookup.
    pub fn with_auth_resolver(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.auth_resolver = Some(resolver);
        self
    }

    /// Attaches explicit `SUBSCRIPTION_PLAN_*` definitions for direct PostgreSQL plan resolution
    /// when billing is enabled without an attached [`AuthResolver`].
    pub fn with_subscription_plans(mut self, plans: Vec<SubscriptionPlan>) -> Self {
        self.subscription_plans = Some(plans);
        self
    }

    /// Attaches a [`WorkflowQuotaCache`] honoring `WORKFLOW_QUOTA_CACHE_TTL_SECONDS` (`#14693`).
    pub fn with_quota_cache(mut self, quota_cache: WorkflowQuotaCache) -> Self {
        self.quota_cache = Some(quota_cache);
        self
    }

    /// Whether a key may still be kept as written (`PresentedKeysAtRest.mayHoldKeysAsWritten`):
    /// until the installation records that every one is protected. A database that cannot
    /// say counts as yes.
    async fn may_hold_keys_as_written(&self) -> bool {
        let now = Instant::now();
        let fresh = |(_, checked_at): &(bool, Instant)| {
            now.saturating_duration_since(*checked_at) < PROTECTION_CHECK_TTL
        };
        if let Some((is_protected, _)) = self.protection.lock().filter(fresh) {
            return !is_protected;
        }
        let executed_at = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(EXECUTED_AT_SQL)
            .bind(PROTECTED_AT_REST_MARKER)
            .fetch_one(&self.pool)
            .await;
        let is_protected = match executed_at {
            Ok(executed_at) => executed_at.is_some(),
            Err(error) => {
                tracing::error!(%error, "PresentedKeysAtRest: could not tell whether the keys presented to OneUptime are protected at rest yet; they are looked up as written too until it can");
                false
            }
        };
        *self.protection.lock() = Some((is_protected, now));
        !is_protected
    }

    async fn find_rows(
        &self,
        table: &'static str,
        query: Value,
        columns: &[&str],
        sort: Option<Value>,
        limit: u32,
    ) -> Result<Vec<PgRow>, WorkflowError> {
        let select: Map<String, Value> = columns
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let sort = sort.and_then(|sort| sort.as_object().cloned());
        let found = self
            .service
            .find_by(
                table_of(table)?,
                object(query),
                Some(&select),
                sort.as_ref(),
                0,
                limit,
                &InteractionProps::root(),
                false,
            )
            .await
            .map_err(stored)?;
        Ok(found.rows)
    }

    /// The workflow a row of `Workflow` is.
    async fn definition(&self, row: &PgRow) -> Result<WorkflowDefinition, WorkflowError> {
        let project_id = text(row, "projectId");
        let run_as = self.run_as(row, &project_id).await?;
        Ok(WorkflowDefinition {
            id: text(row, "_id"),
            project_id,
            name: text(row, "name"),
            is_enabled: row.get("isEnabled") == Some(&Value::Bool(true)),
            is_archived: row.get("isArchived") == Some(&Value::Bool(true)),
            trigger_id: optional_text(row, "triggerId"),
            trigger_arguments: object(row.get("triggerArguments").cloned().unwrap_or_default()),
            webhook_secret_key: optional_text(row, WEBHOOK_KEY.column),
            webhook_signing_secret: optional_text(row, "webhookSigningSecret"),
            incoming_email_secret_key: optional_text(row, INCOMING_EMAIL_KEY.column),
            run_as,
            graph: workflow_graph(row.get("graph").unwrap_or(&Value::Null)),
        })
    }

    /// What the workflow runs as, its custom role read as `readRole` reads it. A setting
    /// that cannot be read, or a role that is gone, is a custom role that gives nothing: such
    /// a workflow runs with no more than a member's permissions, and never with the
    /// project's global variables.
    async fn run_as(&self, row: &PgRow, project_id: &str) -> Result<WorkflowRunAs, WorkflowError> {
        match row.get("runAs").and_then(Value::as_str) {
            None | Some("" | "Default") => Ok(WorkflowRunAs::Default),
            Some("ProjectOwner") => Ok(WorkflowRunAs::ProjectOwner),
            Some("CustomRole") => {
                let role_id = text(row, "runAsCustomRoleId");
                self.custom_role(&role_id, project_id).await
            }
            Some(_) => Ok(WorkflowRunAs::CustomRole {
                role_id: String::new(),
                role_name: None,
                permissions: Vec::new(),
            }),
        }
    }

    async fn custom_role(
        &self,
        role_id: &str,
        project_id: &str,
    ) -> Result<WorkflowRunAs, WorkflowError> {
        let role = match Uuid::parse_str(role_id) {
            Ok(_) => run_as::read_role(&self.service, role_id, project_id)
                .await
                .map_err(stored)?,
            Err(_) => None,
        };
        let (role_name, permissions) = match role {
            Some(role) => (Some(role.name), role.rows),
            None => (None, Vec::new()),
        };
        Ok(WorkflowRunAs::CustomRole {
            role_id: role_id.to_string(),
            role_name,
            permissions,
        })
    }

    /// `findOneByPresentedKey`: the workflow whose `key` column holds `presented`.
    async fn find_by_key(
        &self,
        key: KeyColumn,
        presented: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        let Some(presented) = normalize_key(presented, key.is_object_id) else {
            return Ok(None);
        };
        let mut found = None;
        for secret in &self.secrets {
            let hash = ou_crypto::legacy_hash_bare(&presented, secret);
            let query = json!({ key.hash_column: hash });
            found = self
                .find_rows("Workflow", query, &WORKFLOW_COLUMNS, None, 1)
                .await?
                .into_iter()
                .next();
            if found.is_some() {
                break;
            }
        }
        if let Some(row) = found.filter(|row| holds_key(row, key, &presented)) {
            return Ok(Some(self.definition(&row).await?));
        }
        // A key kept as it was written, before keys were encrypted.
        if key.is_object_id && Uuid::parse_str(&presented).is_err() {
            return Ok(None);
        }
        if !self.may_hold_keys_as_written().await {
            return Ok(None);
        }
        let sql = format!(
            "SELECT \"_id\"::text FROM \"Workflow\" WHERE \"{}\" = $1 AND \"deletedAt\" IS NULL LIMIT 1",
            key.column
        );
        let id: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&presented)
            .fetch_optional(&self.pool)
            .await
            .map_err(stored)?;
        let Some(id) = id else {
            return Ok(None);
        };
        Ok(self.get_workflow(&id).await?.filter(|workflow| {
            let held = match key.is_object_id {
                true => &workflow.incoming_email_secret_key,
                false => &workflow.webhook_secret_key,
            };
            held.as_deref()
                .and_then(|held| normalize_key(held, key.is_object_id))
                .is_some_and(|held| ou_crypto::timing_safe_equal(&presented, &held))
        }))
    }

    /// Those of the workflows `ids` of `project_id` that a grant of `access` which runs
    /// workflows reaches.
    async fn reached_by_hand(
        &self,
        project_id: &str,
        ids: &BTreeSet<String>,
        access: &RunByHand<'_>,
    ) -> Result<BTreeSet<String>, WorkflowError> {
        let mut reached = BTreeSet::new();
        if ids.is_empty() {
            return Ok(reached);
        }
        let table = table_of("Workflow")?;
        let query = object(json!({ "_id": { "_type": "Includes", "value": ids } }));
        let select = object(json!({ "_id": true }));
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        // An editor runs the workflows they may change: the update scope of their grants -
        // labels, owned scope, and a block on a label the workflow carries.
        if access.may_edit {
            let mut change = UpdateBy::new(query.clone(), Map::new(), access.props.clone());
            change.limit = limit;
            let found = self
                .service
                .find_rows_and_hold_update_to_them(table, &mut change, &select)
                .await;
            reached.extend(ids_found(found)?);
        }
        // A Workflow Member runs the workflows their Workflow Member grant alone reaches, read
        // with that grant's rows only, so a grant that only shows workflows widens nothing.
        if access.may_run_only && !access.one_step && reached.len() < ids.len() {
            let held = props_holding_only(access.props, project_id, access.run_only_permissions);
            let mut read = FindBy::new(query, held);
            read.select = Some(select);
            read.limit = limit;
            let found = self.service.find_with(table, read).await;
            reached.extend(ids_found(found.map(|found| found.rows))?);
        }
        Ok(reached)
    }

    /// A run as Node's runner first writes it (`WorkflowLogService.create`): who it is of,
    /// whether it can be run again and with what, and what it runs as. A column with no
    /// value is left to its default.
    fn new_log_row(log: &WorkflowLogRecord) -> Result<PgRow, WorkflowError> {
        // Null for a test of one step, and for a run started with more than its row keeps
        // (`kept_trigger_values`): neither can be run again.
        let kept = Some(&log.trigger_values)
            .filter(|values| values.as_object().is_some())
            .and_then(run_again_values);
        let (run_as, role_name) = match &log.run_as {
            WorkflowRunAs::Default => ("Default", None),
            WorkflowRunAs::ProjectOwner => ("ProjectOwner", None),
            WorkflowRunAs::CustomRole { role_name, .. } => ("CustomRole", role_name.clone()),
        };
        let mut row = Map::new();
        row.insert("_id".into(), json!(log.id));
        row.insert("projectId".into(), json!(log.project_id));
        row.insert("workflowId".into(), json!(log.workflow_id));
        row.insert(
            "workflowStatus".into(),
            json!(status_text(log.workflow_status)),
        );
        row.insert("logs".into(), json!(storable_text(&log.logs)));
        row.insert("isTestRun".into(), json!(log.is_test_run));
        row.insert("canRunAgain".into(), json!(kept.is_some()));
        row.insert("triggerValues".into(), json!(kept));
        row.insert("startedByUserId".into(), json!(log.started_by_user_id));
        row.insert("runAs".into(), json!(run_as));
        row.insert("runAsCustomRoleName".into(), json!(role_name));
        row.insert(
            "runAsGivenByUserId".into(),
            json!(log.run_as_given_by_user_id),
        );
        row.insert(
            "runAsGivenByApiKeyId".into(),
            json!(log.run_as_given_by_api_key_id),
        );
        row.insert(
            "runAsGivenByApiKeyName".into(),
            json!(log.run_as_given_by_api_key_name),
        );
        row.insert("stepTrace".into(), stored_trace(log));
        row.insert("resumeData".into(), json!(stored_resume_data(log)));
        row.insert("resumeAt".into(), time(log.resume_at));
        row.insert("startedAt".into(), time(log.started_at));
        row.insert("completedAt".into(), time(log.completed_at));
        row.retain(|_, value| !value.is_null());
        Ok(row)
    }
}

#[async_trait]
impl WorkflowStore for PgWorkflowStore {
    async fn get_workflow(
        &self,
        workflow_id: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        if Uuid::parse_str(workflow_id).is_err() {
            return Ok(None);
        }
        let query = json!({ "_id": workflow_id });
        let rows = self
            .find_rows("Workflow", query, &WORKFLOW_COLUMNS, None, 1)
            .await?;
        match rows.first() {
            Some(row) => Ok(Some(self.definition(row).await?)),
            None => Ok(None),
        }
    }

    async fn find_workflow_by_webhook_key(
        &self,
        secret_key: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        self.find_by_key(WEBHOOK_KEY, secret_key).await
    }

    async fn find_workflow_by_incoming_email_key(
        &self,
        secret_key: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        self.find_by_key(INCOMING_EMAIL_KEY, secret_key).await
    }

    async fn find_workflows_by_triggers(
        &self,
        project_id: &str,
        trigger_ids: &[String],
    ) -> Result<Vec<WorkflowDefinition>, WorkflowError> {
        if Uuid::parse_str(project_id).is_err() || trigger_ids.is_empty() {
            return Ok(Vec::new());
        }
        let query = json!({
            "projectId": project_id,
            "triggerId": { "_type": "Includes", "value": trigger_ids },
            "isEnabled": true,
            "isArchived": false,
        });
        let rows = self
            .find_rows("Workflow", query, &WORKFLOW_COLUMNS, None, LIMIT_MAX)
            .await?;
        let mut workflows = Vec::with_capacity(rows.len());
        for row in &rows {
            workflows.push(self.definition(row).await?);
        }
        Ok(workflows)
    }

    async fn list_variables(
        &self,
        project_id: &str,
        workflow_id: &str,
    ) -> Result<Vec<WorkflowVariable>, WorkflowError> {
        let mut variables: Vec<WorkflowVariable> = Vec::new();
        if Uuid::parse_str(workflow_id).is_ok() {
            let local = json!({ "workflowId": workflow_id });
            let local_rows = self
                .find_rows(
                    "WorkflowVariable",
                    local,
                    &VARIABLE_COLUMNS,
                    None,
                    LIMIT_MAX,
                )
                .await?;
            variables.extend(local_rows.iter().map(variable));
        }
        if Uuid::parse_str(project_id).is_ok() {
            let global = json!({ "workflowId": { "_type": "IsNull" }, "projectId": project_id });
            let global_rows = self
                .find_rows(
                    "WorkflowVariable",
                    global,
                    &VARIABLE_COLUMNS,
                    None,
                    LIMIT_MAX,
                )
                .await?;
            let mut global_names: HashSet<String> = HashSet::new();
            for row in &global_rows {
                let var = variable(row);
                if !var.name.is_empty() {
                    global_names.insert(var.name.clone());
                }
                variables.push(var);
            }

            // Shared project-global `RunbookVariable` entries not shadowed by a `WorkflowVariable`
            // are exposed under `{{global.variables.NAME}}` and included in secret redaction
            // (`RunWorkflow.getVariables`).
            let shared_query =
                json!({ "runbookId": { "_type": "IsNull" }, "projectId": project_id });
            let rb_rows = self
                .find_rows(
                    "RunbookVariable",
                    shared_query,
                    &RUNBOOK_VARIABLE_COLUMNS,
                    None,
                    LIMIT_MAX,
                )
                .await?;
            for row in &rb_rows {
                let name = text(row, "name");
                if name.is_empty() || !global_names.insert(name.clone()) {
                    continue;
                }
                let is_secret = row.get("isSecret") == Some(&Value::Bool(true));
                let content = if is_secret {
                    text(row, "secretValue")
                } else {
                    text(row, "value")
                };
                variables.push(WorkflowVariable {
                    id: text(row, "_id"),
                    project_id: text(row, "projectId"),
                    workflow_id: None,
                    name,
                    content,
                    is_secret,
                    variable_type: WorkflowVariableType::Text,
                    oauth_access_token: None,
                    oauth_client_secret: None,
                    oauth_refresh_token: None,
                    oauth_token_expires_at: None,
                });
            }
        }
        Ok(variables)
    }

    async fn save_log(&self, log: WorkflowLogRecord) -> Result<(), WorkflowError> {
        let id = Uuid::parse_str(&log.id)
            .map_err(|_| WorkflowError::Internal(format!("A run's id is not an id: {}", log.id)))?;
        // A run written on as Node's runner writes it on: its columns, without hooks
        // (`updateColumnsByIdWithoutHooks`), including Run-As audit attribution.
        let (run_as, role_name) = match &log.run_as {
            WorkflowRunAs::Default => ("Default", None),
            WorkflowRunAs::ProjectOwner => ("ProjectOwner", None),
            WorkflowRunAs::CustomRole { role_name, .. } => ("CustomRole", role_name.clone()),
        };
        let given_by_user_uuid = log
            .run_as_given_by_user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let given_by_api_key_uuid = log
            .run_as_given_by_api_key_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let written = sqlx::query(
            "UPDATE \"WorkflowLog\" SET \"workflowStatus\" = $2, \"logs\" = $3, \
             \"stepTrace\" = $4, \"resumeData\" = $5, \"resumeAt\" = $6, \"startedAt\" = $7, \
             \"completedAt\" = $8, \"runAs\" = $9, \"runAsCustomRoleName\" = $10, \
             \"runAsGivenByUserId\" = $11, \"runAsGivenByApiKeyId\" = $12, \
             \"runAsGivenByApiKeyName\" = $13, \"updatedAt\" = CURRENT_TIMESTAMP \
             WHERE \"_id\" = $1",
        )
        .bind(id)
        .bind(status_text(log.workflow_status))
        .bind(storable_text(&log.logs))
        .bind(sqlx::types::Json(stored_trace(&log)))
        .bind(stored_resume_data(&log).map(sqlx::types::Json))
        .bind(log.resume_at)
        .bind(log.started_at)
        .bind(log.completed_at)
        .bind(run_as)
        .bind(role_name)
        .bind(given_by_user_uuid)
        .bind(given_by_api_key_uuid)
        .bind(log.run_as_given_by_api_key_name.as_deref())
        .execute(&self.pool)
        .await
        .map_err(stored)?;
        if written.rows_affected() > 0 {
            return Ok(());
        }
        let row = Self::new_log_row(&log)?;
        self.service
            .create(
                table_of("WorkflowLog")?,
                row,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await
            .map_err(stored)?;
        Ok(())
    }

    async fn get_log(&self, log_id: &str) -> Result<Option<WorkflowLogRecord>, WorkflowError> {
        if Uuid::parse_str(log_id).is_err() {
            return Ok(None);
        }
        let query = json!({ "_id": log_id });
        let rows = self
            .find_rows("WorkflowLog", query, &LOG_COLUMNS, None, 1)
            .await?;
        Ok(rows.first().map(log_record))
    }

    async fn take_waiting_run(
        &self,
        log_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<WorkflowLogRecord>, WorkflowError> {
        let Ok(id) = Uuid::parse_str(log_id) else {
            return Ok(None);
        };
        // The second of two that ask at once waits for the row, and then finds it taken.
        let taken = sqlx::query(
            "UPDATE \"WorkflowLog\" SET \"workflowStatus\" = $3, \"resumeAt\" = NULL, \
             \"updatedAt\" = $4 WHERE \"_id\" = $1 AND \"workflowStatus\" = $2",
        )
        .bind(id)
        .bind(status_text(WorkflowStatus::Waiting))
        .bind(status_text(WorkflowStatus::Running))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(stored)?;
        if taken.rows_affected() == 0 {
            return Ok(None);
        }
        self.get_log(log_id).await
    }

    async fn list_logs_for_workflow(
        &self,
        workflow_id: &str,
        limit: usize,
    ) -> Result<Vec<WorkflowLogRecord>, WorkflowError> {
        if Uuid::parse_str(workflow_id).is_err() || limit == 0 {
            return Ok(Vec::new());
        }
        let query = json!({ "workflowId": workflow_id });
        let limit = u32::try_from(limit).unwrap_or(LIMIT_MAX).min(LIMIT_MAX);
        let rows = self
            .find_rows(
                "WorkflowLog",
                query,
                &LOG_COLUMNS,
                Some(json!({ "createdAt": "DESC" })),
                limit,
            )
            .await?;
        Ok(rows.iter().map(log_record).collect())
    }

    async fn find_stuck_log_ids(
        &self,
        status: WorkflowStatus,
        cutoff: DateTime<Utc>,
        after_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>, WorkflowError> {
        // What a run of each status is stuck by: never started, never woken, or silent.
        let column = match status {
            WorkflowStatus::Scheduled => "createdAt",
            WorkflowStatus::Waiting => "resumeAt",
            WorkflowStatus::Running => "updatedAt",
            _ => return Ok(Vec::new()),
        };
        let after = after_id.and_then(|id| Uuid::parse_str(id).ok());
        let sql = format!(
            "SELECT \"_id\"::text FROM \"WorkflowLog\" WHERE \"workflowStatus\" = $1 \
             AND \"{column}\" < $2 AND \"deletedAt\" IS NULL \
             AND ($3::uuid IS NULL OR \"_id\" > $3::uuid) ORDER BY \"_id\" LIMIT $4"
        );
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(status_text(status))
            .bind(cutoff)
            .bind(after)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(stored)
    }

    async fn names_of_person(&self, user_id: &str) -> Vec<String> {
        const COLUMNS: [&str; 2] = ["name", "email"];
        if Uuid::parse_str(user_id).is_err() {
            return Vec::new();
        }
        let query = json!({ "_id": user_id });
        match self.find_rows("User", query, &COLUMNS, None, 1).await {
            Ok(rows) => {
                let person = rows.first();
                let names = COLUMNS
                    .iter()
                    .filter_map(|column| optional_text(person?, column));
                names.collect()
            }
            Err(err) => {
                tracing::error!(%err, "could not read who started a test run of a workflow");
                Vec::new()
            }
        }
    }

    async fn mark_timed_out_atomic(
        &self,
        log_id: &str,
        expected_status: WorkflowStatus,
        log_line: &str,
        clear_resume_state: bool,
        now: DateTime<Utc>,
    ) -> Result<bool, WorkflowError> {
        let Ok(id) = Uuid::parse_str(log_id) else {
            return Ok(false);
        };
        let ended: Option<(Uuid, bool)> = sqlx::query_as(
            "UPDATE \"WorkflowLog\" SET \"workflowStatus\" = 'Error', \"updatedAt\" = $4, \
             \"logs\" = CASE WHEN COALESCE(\"logs\", '') = '' THEN $3 \
             ELSE \"logs\" || E'\\n' || $3 END, \
             \"completedAt\" = CASE WHEN $5 THEN $4 ELSE \"completedAt\" END, \
             \"resumeData\" = CASE WHEN $5 THEN NULL ELSE \"resumeData\" END, \
             \"resumeAt\" = CASE WHEN $5 THEN NULL ELSE \"resumeAt\" END \
             WHERE \"_id\" = $1 AND \"workflowStatus\" = $2 \
             RETURNING \"workflowId\", \"startedByUserId\" IS NULL \
             AND \"stepTrace\"->>'isDryRun' IS DISTINCT FROM 'true' \
             AND \"stepTrace\"->>'singleStepComponentId' IS NULL",
        )
        .bind(id)
        .bind(status_text(expected_status))
        .bind(log_line)
        .bind(now)
        .bind(clear_resume_state)
        .fetch_optional(&self.pool)
        .await
        .map_err(stored)?;
        let Some((workflow_id, counts)) = ended else {
            return Ok(false);
        };
        // As `WorkflowLogRecord::end_that_counts` says.
        if counts {
            note_end_of_run(&self.pool, workflow_id, id, RunEnd::Failed, now).await;
        }
        Ok(true)
    }

    async fn note_end_of_run(&self, log: &WorkflowLogRecord) {
        let ids = (Uuid::parse_str(&log.workflow_id), Uuid::parse_str(&log.id));
        if let (Some(end), (Ok(workflow_id), Ok(run_id))) = (log.end_that_counts(), ids) {
            let ended_at = log.completed_at.unwrap_or_else(Utc::now);
            note_end_of_run(&self.pool, workflow_id, run_id, end, ended_at).await;
        }
    }

    async fn record_webhook_accepted(
        &self,
        workflow_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        let Ok(id) = Uuid::parse_str(workflow_id) else {
            return Ok(());
        };
        // Skip bumping updatedAt, matching Node's `updateColumnsByIdWithoutHooks({ skipUpdateDateColumn: true })`.
        sqlx::query(
            "UPDATE \"Workflow\" SET \"lastWebhookRequestAt\" = $2, \
             \"lastWebhookError\" = NULL, \"lastWebhookErrorAt\" = NULL \
             WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
        )
        .bind(id)
        .bind(at)
        .execute(&self.pool)
        .await
        .map_err(stored)?;
        Ok(())
    }

    async fn record_webhook_error(
        &self,
        workflow_id: &str,
        message: &str,
        at: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        let Ok(id) = Uuid::parse_str(workflow_id) else {
            return Ok(());
        };
        let existing: Option<(Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT \"lastWebhookError\", \"lastWebhookErrorAt\" FROM \"Workflow\" \
             WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(stored)?;
        if let Some((Some(prev_msg), Some(prev_at))) = existing {
            if prev_msg == message
                && (at - prev_at).num_milliseconds() < HUNTRESS_ERROR_RECORD_INTERVAL_MS
            {
                return Ok(());
            }
        }
        sqlx::query(
            "UPDATE \"Workflow\" SET \"lastWebhookError\" = $2, \"lastWebhookErrorAt\" = $3 \
             WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
        )
        .bind(id)
        .bind(message)
        .bind(at)
        .execute(&self.pool)
        .await
        .map_err(stored)?;
        Ok(())
    }

    async fn get_webhook_state(
        &self,
        workflow_id: &str,
    ) -> Result<WorkflowWebhookState, WorkflowError> {
        let Ok(id) = Uuid::parse_str(workflow_id) else {
            return Ok(WorkflowWebhookState::default());
        };
        let row: Option<(Option<DateTime<Utc>>, Option<String>, Option<DateTime<Utc>>)> =
            sqlx::query_as(
                "SELECT \"lastWebhookRequestAt\", \"lastWebhookError\", \"lastWebhookErrorAt\" \
             FROM \"Workflow\" WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(stored)?;
        Ok(match row {
            Some((req_at, err, err_at)) => WorkflowWebhookState {
                last_webhook_request_at: req_at,
                last_webhook_error: err,
                last_webhook_error_at: err_at,
            },
            None => WorkflowWebhookState::default(),
        })
    }

    async fn is_project_blocked(&self, project_id: &str) -> Result<bool, WorkflowError> {
        let Ok(id) = Uuid::parse_str(project_id) else {
            return Ok(false);
        };
        let blocked: Option<Option<bool>> = sqlx::query_scalar(
            "SELECT \"isBlocked\" FROM \"Project\" WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(stored)?;
        Ok(blocked.flatten() == Some(true))
    }

    async fn scheduled_workflows(
        &self,
        after: &str,
        limit: usize,
    ) -> Result<Vec<ScheduledWorkflow>, WorkflowError> {
        kept_schedules::page_after(&self.pool, after, limit)
            .await
            .map_err(stored)
    }

    async fn scheduled_workflow(
        &self,
        workflow_id: &str,
    ) -> Result<Option<ScheduledWorkflow>, WorkflowError> {
        kept_schedules::find(&self.pool, workflow_id)
            .await
            .map_err(stored)
    }

    async fn keep_schedule(
        &self,
        workflow_id: &str,
        from: &KeptSchedule,
        to: &KeptSchedule,
    ) -> Result<(), WorkflowError> {
        kept_schedules::keep(&self.pool, workflow_id, from, to)
            .await
            .map_err(stored)
    }

    async fn forget_ended_schedules(&self) -> Result<(), WorkflowError> {
        kept_schedules::forget_ended(&self.pool, None)
            .await
            .map_err(stored)
    }

    async fn has_run_since(
        &self,
        workflow_id: &str,
        since: DateTime<Utc>,
    ) -> Result<bool, WorkflowError> {
        kept_schedules::has_run_since(&self.pool, workflow_id, since)
            .await
            .map_err(stored)
    }

    async fn check_plan_refusal(&self, project_id: &str) -> Result<Option<String>, WorkflowError> {
        let Some(plan) = self.resolve_project_plan(project_id).await? else {
            return Ok(None);
        };
        if plan.is_subscription_unpaid {
            return Ok(Some(SUBSCRIPTION_UNPAID_REFUSAL.to_string()));
        }
        let allowed = runs_allowed(plan.plan);
        if allowed == 0 {
            return Ok(Some(format!(
                "Workflows do not run on the {} plan. Upgrade to the {} plan or above to run them.",
                plan.plan.as_str(),
                PlanType::Growth.as_str()
            )));
        }
        let ran: i64 = match &self.quota_cache {
            Some(cache) => cache
                .get_or_count_30d_runs(&self.pool, project_id)
                .await
                .map_err(stored)?,
            None => count_30d_workflow_runs(&self.pool, project_id)
                .await
                .map_err(stored)?,
        };
        Ok((ran >= allowed).then(|| {
            format!(
                "Workflow cannot run because it already ran {ran} in the last 30 days. Your current plan limit is {allowed}"
            )
        }))
    }

    async fn resolve_project_plan(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlan>, WorkflowError> {
        if let Some(ref resolver) = self.auth_resolver {
            return resolver.get_current_plan(project_id).await.map_err(stored);
        }
        if !self.service.rbac().is_billing_enabled {
            return Ok(None);
        }
        let cache_key = project_id.to_lowercase();
        let now = Instant::now();
        if let Some((cached, checked_at)) = self.plan_cache.lock().get(&cache_key).copied() {
            if now.saturating_duration_since(checked_at) < PROJECT_PLAN_CACHE_TTL {
                return Ok(Some(cached));
            }
        }
        let Ok(id) = Uuid::parse_str(project_id) else {
            return Err(WorkflowError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            )));
        };
        let row: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
                      "paymentProviderMeteredSubscriptionStatus"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(stored)?;
        let Some((plan_id, sub_status, metered_status)) = row else {
            return Err(WorkflowError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            )));
        };
        let plan_id = plan_id.unwrap_or_default();
        if plan_id.is_empty() {
            return Err(WorkflowError::BadData(NO_PLAN_YET_MESSAGE.to_string()));
        }
        let env_plans;
        let plans: &[SubscriptionPlan] = match &self.subscription_plans {
            Some(configured) => configured.as_slice(),
            None => {
                env_plans = SubscriptionPlan::from_env(std::env::vars());
                env_plans.as_slice()
            }
        };
        let plan = plans
            .iter()
            .find(|p| p.monthly_plan_id == plan_id || p.yearly_plan_id == plan_id)
            .and_then(|p| PlanType::parse(&p.name))
            .ok_or_else(|| WorkflowError::BadData("Plan ID is invalid".to_string()))?;
        let is_subscription_unpaid = !is_subscription_active(sub_status.as_deref())
            || !is_subscription_active(metered_status.as_deref());
        let resolved = ProjectPlan {
            plan,
            is_subscription_unpaid,
        };
        self.plan_cache.lock().insert(cache_key, (resolved, now));
        Ok(Some(resolved))
    }

    async fn increment_monthly_workflow_run_count(&self, project_id: &str) {
        if let Some(cache) = &self.quota_cache {
            cache.increment(project_id).await;
        }
    }

    async fn refused_by_hand(
        &self,
        project_id: &str,
        ids: &BTreeSet<String>,
        access: &RunByHand<'_>,
    ) -> Result<BTreeMap<String, String>, WorkflowError> {
        // Refused, one that is gone too, until something lets them run it.
        let mut refused: BTreeMap<String, String> = ids
            .iter()
            .map(|id| (id.clone(), access.refusal.to_string()))
            .collect();
        // What each runs as, read as OneUptime: a run by hand decides what the workflow starts
        // with, and its steps act with the workflow's permissions, so only someone who holds
        // what it runs as starts one (`assertHoldsWhatItRunsAs`). Who approves lets its next
        // steps act with them.
        let known: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT \"_id\"::text, \"runAs\", \"runAsCustomRoleId\"::text FROM \"Workflow\" \
             WHERE \"_id\" = ANY($1) AND \"deletedAt\" IS NULL",
        )
        .bind(known)
        .fetch_all(&self.pool)
        .await
        .map_err(stored)?;
        let mut held = BTreeSet::new();
        for (id, run_as, custom_role_id) in rows {
            let run_as = run_as.map(Value::String);
            // Running a single step on its own takes pinned outputs and acts as the workflow, so
            // for a default-permission workflow it requires an unblocked project-wide editor.
            let action = if access.one_step
                && run_as::read_run_as(run_as.as_ref()) == Some(RunAsKind::Default)
            {
                RunAsAction::Change
            } else {
                access.action
            };
            let may_act = run_as::assert_may_act(
                &self.service,
                run_as.as_ref(),
                custom_role_id.as_deref(),
                project_id,
                access.props,
                action,
            );
            match may_act.await {
                Ok(()) => {
                    held.insert(id);
                }
                Err(DbError::NotAuthorized(words)) => {
                    refused.insert(id, words);
                }
                Err(other) => return Err(stored(other)),
            }
        }
        let reached = match access.props.is_master_admin || access.props.is_root {
            true => held,
            false => self.reached_by_hand(project_id, &held, access).await?,
        };
        refused.retain(|id, _| !reached.contains(id));
        Ok(refused)
    }

    async fn find_run_records(
        &self,
        table: &'static PgTableDescriptor,
        read: &RunRecordRead,
        props: &InteractionProps,
    ) -> Result<Vec<Map<String, Value>>, WorkflowError> {
        // `{ ...props, tenantId: projectId }`, newest first.
        let mut props = props.clone();
        props.tenant_id = Some(read.project_id.clone());
        let mut find = FindBy::new(read.query.clone(), props);
        find.select = Some(read.select.clone());
        find.sort = Some(Map::from_iter([("createdAt".to_string(), json!("DESC"))]));
        find.limit = read.limit;
        find.narrowed_by = read.narrowed_by.clone();
        let found = self
            .service
            .find_with(table, find)
            .await
            .map_err(read_refusal)?;
        Ok(found.rows)
    }

    async fn read_workflow_for_caller(
        &self,
        workflow_id: &str,
        project_id: &str,
        props: &InteractionProps,
    ) -> Result<Option<String>, WorkflowError> {
        let Ok(wf_uuid) = Uuid::parse_str(workflow_id) else {
            return Ok(None);
        };
        let mut caller_props = props.clone();
        caller_props.tenant_id = Some(project_id.to_string());
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let row = self
            .service
            .find_one_by_id(table_of("Workflow")?, wf_uuid, Some(&select), &caller_props)
            .await
            .map_err(read_refusal)?;
        let Some(row) = row else {
            return Ok(None);
        };
        if text(&row, "projectId") != project_id {
            return Ok(None);
        }
        Ok(Some(text(&row, "_id")))
    }

    async fn list_step_sample_runs_for_caller(
        &self,
        workflow_id: &str,
        project_id: &str,
        skip: usize,
        limit: usize,
        props: Option<&InteractionProps>,
    ) -> Result<Vec<StepSampleRun>, WorkflowError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("createdAt".to_string(), Value::Bool(true)),
            ("stepTrace".to_string(), Value::Bool(true)),
        ]);
        let sort = Map::from_iter([("createdAt".to_string(), json!("DESC"))]);
        let query = object(json!({
            "workflowId": workflow_id,
            "projectId": project_id,
        }));
        let caller_props = match props {
            Some(p) => {
                let mut cloned = p.clone();
                cloned.tenant_id = Some(project_id.to_string());
                cloned
            }
            None => InteractionProps::root(),
        };
        let found = self
            .service
            .find_by(
                table_of("WorkflowLog")?,
                query,
                Some(&select),
                Some(&sort),
                u64::try_from(skip).unwrap_or(u64::MAX),
                u32::try_from(limit).unwrap_or(LIMIT_MAX),
                &caller_props,
                false,
            )
            .await
            .map_err(read_refusal)?;
        Ok(found
            .rows
            .into_iter()
            .map(|row| StepSampleRun {
                created_at: optional_time(&row, "createdAt"),
                step_trace: row.get("stepTrace").cloned().unwrap_or(Value::Null),
            })
            .collect())
    }

    async fn resolve_run_as_grant(
        &self,
        workflow: &WorkflowDefinition,
    ) -> Result<RunAsGrant, WorkflowError> {
        if !workflow.run_as.is_raised() {
            return Ok(RunAsGrant::default());
        }
        let Ok(wf_uuid) = Uuid::parse_str(&workflow.id) else {
            return Ok(run_as::grant_from_workflow_run_as(&workflow.run_as));
        };
        let row: Option<(
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        )> = sqlx::query_as(
            "SELECT \"runAs\", \"runAsCustomRoleId\"::text, \
             \"runAsGivenByUserId\"::text, \"runAsGivenByApiKeyId\"::text \
             FROM \"Workflow\" WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
        )
        .bind(wf_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(stored)?;
        let Some((run_as_str, custom_role_id, given_by_user_id, given_by_api_key_id)) = row else {
            return Err(WorkflowError::NotFound("Workflow not found".to_string()));
        };
        let run_as_val = run_as_str.map(Value::String);
        run_as::resolve_for_run(
            &self.pool,
            &self.service,
            &workflow.project_id,
            run_as_val.as_ref(),
            custom_role_id.as_deref(),
            given_by_user_id.as_deref(),
            given_by_api_key_id.as_deref(),
        )
        .await
    }
}

/// The caller's props holding only their rows of `permissions` in the project - and every block
/// row - and none of their global permissions (`PropsHoldingOnly.build`): for asking which
/// workflows one grant reaches. Who the caller is - user, project, teams - is kept, so labels
/// and owned scope still apply.
fn props_holding_only(
    props: &InteractionProps,
    project_id: &str,
    permissions: &[&str],
) -> InteractionProps {
    let access = props.tenant_access(project_id);
    let rows = access
        .map(|access| {
            access
                .permissions
                .iter()
                .filter(|row| {
                    row.is_block_permission || permissions.contains(&row.permission.as_str())
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut held = props.clone();
    held.tenant_id = Some(project_id.to_string());
    held.user_global_access_permission = Some(ou_db_pg::UserGlobalAccessPermission {
        project_ids: vec![project_id.to_string()],
        global_permissions: Vec::new(),
    });
    held.user_tenant_access_permission = std::collections::HashMap::from([(
        project_id.to_string(),
        ou_db_pg::UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: access.is_some_and(|access| access.is_sso_sign_in_awaited),
        },
    )]);
    held
}

/// The trace of a run's steps as its row keeps it, without the null characters that a step can be
/// handed and PostgreSQL does not store.
fn stored_trace(log: &WorkflowLogRecord) -> Value {
    storable_json(&serialize_step_trace(log)).into_owned()
}

/// What a run that waits goes on with, as its row keeps it ([`stored_trace`]).
fn stored_resume_data(log: &WorkflowLogRecord) -> Option<Cow<'_, Value>> {
    log.resume_data.as_ref().map(storable_json)
}

/// A store failure, as the engine reports one.
fn stored(error: impl std::fmt::Display) -> WorkflowError {
    WorkflowError::Internal(error.to_string())
}

/// `SubscriptionStatusUtil.isSubscriptionActive`: no status, or one Stripe still collects on.
fn is_subscription_active(status: Option<&str>) -> bool {
    match status {
        None | Some("") => true,
        Some(status) => matches!(status, "active" | "trialing" | "past_due"),
    }
}

/// A refused read as the route answers it: a permission the caller lacks, a query the server
/// cannot read, or something that went wrong.
fn read_refusal(error: DbError) -> WorkflowError {
    match error {
        DbError::NotAuthorized(words) => WorkflowError::NotAuthorized(words),
        DbError::BadData(words) => WorkflowError::BadData(words),
        DbError::NotFound(words) => WorkflowError::NotFound(words),
        other => stored(other),
    }
}

/// The ids of the rows a caller's own read found: none when they may make no such read.
fn ids_found(found: Result<Vec<PgRow>, DbError>) -> Result<Vec<String>, WorkflowError> {
    match found {
        Ok(rows) => Ok(rows.iter().map(|row| text(row, "_id")).collect()),
        Err(DbError::NotAuthorized(_)) => Ok(Vec::new()),
        Err(other) => Err(stored(other)),
    }
}

fn table_of(name: &str) -> Result<&'static PgTableDescriptor, WorkflowError> {
    find_table(name).ok_or(WorkflowError::Internal(format!(
        "{name} is not in the schema"
    )))
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => Map::new(),
    }
}

fn optional_text(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(Value::as_str).map(str::to_string)
}

fn text(row: &PgRow, column: &str) -> String {
    optional_text(row, column).unwrap_or_default()
}

fn optional_time(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.get(column)
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

fn time(at: Option<DateTime<Utc>>) -> Value {
    at.map_or(Value::Null, |at| json!(at.to_rfc3339()))
}

/// `PresentedKey.normalize`: an id trimmed and in lower case, any other key as it is; none
/// when empty.
fn normalize_key(key: &str, is_object_id: bool) -> Option<String> {
    let key = match is_object_id {
        true => key.trim().to_lowercase(),
        false => key.to_string(),
    };
    (!key.is_empty()).then_some(key)
}

/// `withPresentedKeyChecked`: whether `row` holds `presented` in `key`.
fn holds_key(row: &PgRow, key: KeyColumn, presented: &str) -> bool {
    optional_text(row, key.column)
        .and_then(|held| normalize_key(&held, key.is_object_id))
        .is_some_and(|held| ou_crypto::timing_safe_equal(presented, &held))
}

/// `WorkflowStatus`, as stored.
pub fn status_text(status: WorkflowStatus) -> &'static str {
    match status {
        WorkflowStatus::Scheduled => "Scheduled",
        WorkflowStatus::Running => "Running",
        WorkflowStatus::Waiting => "Waiting",
        WorkflowStatus::Success => "Success",
        WorkflowStatus::Error => "Error",
        WorkflowStatus::Timeout => "Timeout",
        WorkflowStatus::WorkflowCountExceeded => "Workflow Count Exceeded",
        WorkflowStatus::NotScheduled => "Not Scheduled",
    }
}

/// A stored status; one this crate does not know is an error.
fn status_of(text: &str) -> WorkflowStatus {
    match text {
        "Scheduled" => WorkflowStatus::Scheduled,
        "Running" => WorkflowStatus::Running,
        "Waiting" => WorkflowStatus::Waiting,
        "Success" => WorkflowStatus::Success,
        "Timeout" => WorkflowStatus::Timeout,
        "Workflow Count Exceeded" => WorkflowStatus::WorkflowCountExceeded,
        "Not Scheduled" => WorkflowStatus::NotScheduled,
        _ => WorkflowStatus::Error,
    }
}

fn variable(row: &PgRow) -> WorkflowVariable {
    let is_oauth = row.get("variableType").and_then(Value::as_str) == Some(OAUTH2_VARIABLE_TYPE);
    WorkflowVariable {
        id: text(row, "_id"),
        project_id: text(row, "projectId"),
        workflow_id: optional_text(row, "workflowId"),
        name: text(row, "name"),
        content: text(row, "content"),
        is_secret: row.get("isSecret") == Some(&Value::Bool(true)),
        variable_type: match is_oauth {
            true => WorkflowVariableType::OAuth2,
            false => WorkflowVariableType::Text,
        },
        oauth_access_token: optional_text(row, "oauthAccessToken"),
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: optional_time(row, "oauthAccessTokenExpiresAt"),
    }
}

fn log_record(row: &PgRow) -> WorkflowLogRecord {
    let parsed_trace = row
        .get("stepTrace")
        .map(deserialize_step_trace)
        .unwrap_or_default();
    let trigger_values = row
        .get("triggerValues")
        .and_then(Value::as_str)
        .and_then(js_json::parse)
        .unwrap_or_default();
    let run_as = match row.get("runAs").and_then(Value::as_str) {
        Some("ProjectOwner") => WorkflowRunAs::ProjectOwner,
        Some("CustomRole") => WorkflowRunAs::CustomRole {
            role_id: String::new(),
            role_name: optional_text(row, "runAsCustomRoleName"),
            permissions: Vec::new(),
        },
        _ => WorkflowRunAs::Default,
    };
    let created_at = optional_time(row, "createdAt").unwrap_or_else(Utc::now);
    WorkflowLogRecord {
        id: text(row, "_id"),
        project_id: text(row, "projectId"),
        workflow_id: text(row, "workflowId"),
        workflow_status: status_of(&text(row, "workflowStatus")),
        logs: text(row, "logs"),
        step_trace: parsed_trace.steps,
        trigger_values,
        resume_data: row
            .get("resumeData")
            .filter(|data| !data.is_null())
            .cloned(),
        resume_at: optional_time(row, "resumeAt"),
        created_at,
        started_at: optional_time(row, "startedAt"),
        updated_at: optional_time(row, "updatedAt").unwrap_or(created_at),
        completed_at: optional_time(row, "completedAt"),
        started_by_user_id: optional_text(row, "startedByUserId"),
        run_as,
        run_as_given_by_user_id: optional_text(row, "runAsGivenByUserId"),
        run_as_given_by_api_key_id: optional_text(row, "runAsGivenByApiKeyId"),
        run_as_given_by_api_key_name: optional_text(row, "runAsGivenByApiKeyName"),
        is_test_run: row.get("isTestRun") == Some(&Value::Bool(true)),
        is_dry_run: parsed_trace.is_dry_run,
    }
}

/// A workflow's graph as the builder saves it, as Node's runner reads it (see the module).
pub fn workflow_graph(graph: &Value) -> WorkflowGraph {
    let empty = Vec::new();
    let nodes = graph
        .get("nodes")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let edges = graph
        .get("edges")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    // A builder node's own id, and the step's id it is drawn for.
    let step_of = |node_id: &Value| {
        nodes
            .iter()
            .find(|node| node.get("id") == Some(node_id))
            .and_then(|node| node.pointer("/data/id"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let mut workflow = WorkflowGraph::default();
    for node in nodes {
        let data = node.get("data").unwrap_or(&Value::Null);
        let field = |name: &str| data.get(name).and_then(Value::as_str);
        if field("nodeType") == Some("PlaceholderNode") {
            continue;
        }
        let Some(id) = field("id") else {
            continue;
        };
        workflow.nodes.push(WorkflowNode {
            id: id.to_string(),
            component_id: field("metadataId").unwrap_or_default().to_string(),
            is_trigger: field("componentType") == Some("Trigger")
                && field("nodeType") == Some("Node"),
            arguments: object(data.get("arguments").cloned().unwrap_or_default()),
            title: None,
        });
        for edge in edges
            .iter()
            .filter(|edge| edge.get("source") == node.get("id"))
        {
            let target = edge.get("target").and_then(step_of);
            let port = edge.get("sourceHandle").and_then(Value::as_str);
            if let (Some(target), Some(port)) = (target, port) {
                workflow.edges.push(WorkflowEdge {
                    source_node_id: id.to_string(),
                    source_port_id: port.to_string(),
                    target_node_id: target,
                });
            }
        }
    }
    workflow
}
