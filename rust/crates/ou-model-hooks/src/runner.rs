//! Hooks for `Runner` (Node's `RunnerService`) plus the shared `runner-job:pending`
//! Valkey hint publisher used by both `Runner` and `RunnerJob`.

use crate::column_writers::{column_permissions, column_write_refusal, holds_column_permission};
use crate::deps::HookCache;
use crate::js;
use async_trait::async_trait;
use ou_config::setup::is_shipped_secret_value;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    CarryForward, CreateBy, DatabaseRequestType, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Fixed UUID of OneUptime's bundled global runner (`BundledGlobalRunner.BUNDLED_GLOBAL_RUNNER_ID`).
pub const BUNDLED_GLOBAL_RUNNER_ID: &str = "00000000-0000-0000-0000-000000000002";

/// Reserved prefix for Kubernetes AI agent runner names.
pub const KUBERNETES_AGENT_NAME_PREFIX: &str = "kubernetes-agent/";

/// Valkey Pub/Sub channel notifying waiting runners of newly claimable jobs.
pub const RUNNER_JOB_PENDING_CHANNEL: &str = "runner-job:pending";

/// The longest name of a Runner, in UTF-16 units (`ColumnLength.ShortText`).
const MAX_NAME_LENGTH: usize = 100;

/// How much of its cluster's hash ends the name of an in-cluster Runner that was too long.
const NAME_HASH_LENGTH: usize = 8;

const RUNNER_ENQ_SEQ_TTL: Duration = Duration::from_secs(3600);

/// Publishes a pending-job hint for `scope` (e.g. `"global"`, `"runner:<id>"`,
/// `"k8s-agent:<id>"`, `"resource-agent:<id>"`) via Valkey.
///
/// Cache failures are logged and never fail the database write.
pub async fn notify_runner_job_pending(cache: &dyn HookCache, scope: &str) {
    let trimmed = scope.trim();
    if trimmed.is_empty() {
        return;
    }

    let seq_key = format!("runner:enq-seq:{trimmed}");
    let idle_key = format!("runner:idle:{trimmed}");
    let token = Uuid::new_v4().to_string();

    if let Err(err) = cache.set(&seq_key, token, RUNNER_ENQ_SEQ_TTL).await {
        tracing::warn!(scope = trimmed, error = %err, "failed to bump runner enqueue sequence");
    }
    if let Err(err) = cache.delete(&idle_key).await {
        tracing::warn!(scope = trimmed, error = %err, "failed to clear runner idle marker");
    }
    if let Err(err) = cache
        .publish(RUNNER_JOB_PENDING_CHANNEL, trimmed.to_string())
        .await
    {
        tracing::warn!(scope = trimmed, error = %err, "failed to publish runner-job:pending hint");
    }
}

/// Model hooks for `Runner`.
#[derive(Clone, Default)]
pub struct RunnerHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for RunnerHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl RunnerHooks {
    /// Creates `RunnerHooks` with an optional Valkey `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    async fn invalidate_auth_cache(&self, ids: &[String]) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        for id in ids {
            let key = format!("runner:auth:{id}");
            if let Err(err) = cache.delete(&key).await {
                tracing::warn!(key, error = %err, "failed to invalidate runner auth cache");
            }
        }
    }
}

#[derive(Debug, Clone)]
struct RunnerUpdateCarry {
    targets: Vec<RunnerTargetSnapshot>,
    capabilities_changed: bool,
    set_project_default: bool,
}

#[derive(Debug, Clone)]
struct RunnerTargetSnapshot {
    id: String,
    project_id: Option<String>,
    is_global_runner: bool,
}

fn is_kubernetes_agent_name(name: &str) -> bool {
    js::trim(name)
        .to_ascii_lowercase()
        .starts_with(KUBERNETES_AGENT_NAME_PREFIX)
}

/// `RunnerService.isKubernetesAgentRunnerRow`: whether a Runner is the one the Kubernetes agent
/// chart registered, by its name or by the posture it reports (in a cluster it names). It runs
/// kubectl for its cluster only, and its identity is issued with the project's telemetry
/// ingestion key, so it is never given a secret, a repository's work or a shell step. Either
/// mark is enough: the name outlives a heartbeat that drops the posture.
pub fn is_kubernetes_agent_runner_row(name: Option<&str>, host_info: Option<&Value>) -> bool {
    let posture = host_info
        .and_then(Value::as_object)
        .and_then(|host| host.get("kubernetes"))
        .and_then(Value::as_object);
    let names_its_cluster = posture.is_some_and(|posture| {
        posture.get("inCluster") == Some(&Value::Bool(true))
            && posture
                .get("clusterIdentifier")
                .and_then(Value::as_str)
                .is_some_and(|cluster| !js::trim(cluster).is_empty())
    });
    name.is_some_and(is_kubernetes_agent_name) || names_its_cluster
}

/// A cluster's name as every comparison reads it (`normalizeKubernetesClusterIdentifier`).
fn normalized_cluster(cluster: &str) -> String {
    js::trim(cluster).to_lowercase()
}

/// The name of `cluster`'s in-cluster Runner (`getKubernetesAgentRunnerNameForCluster`), by which
/// everything tells it from a Runner of the project's own. A cluster too long for it is cut, and
/// told from others cut alike by its hash.
pub fn kubernetes_agent_runner_name(cluster: &str) -> String {
    let name = format!("{KUBERNETES_AGENT_NAME_PREFIX}{cluster}");
    if js::length(&name) <= MAX_NAME_LENGTH {
        return name;
    }
    let kept = MAX_NAME_LENGTH - KUBERNETES_AGENT_NAME_PREFIX.len() - 1 - NAME_HASH_LENGTH;
    let hash = ou_crypto::sha256_hex(normalized_cluster(cluster).as_bytes());
    format!(
        "{KUBERNETES_AGENT_NAME_PREFIX}{}-{}",
        js::slice(cluster, kept),
        &hash[..NAME_HASH_LENGTH]
    )
}

/// The cluster a Runner reports to be of, when it names one.
fn reported_cluster(host_info: &Value) -> Option<String> {
    let named = host_info.get("kubernetes")?.get("clusterIdentifier")?;
    Some(normalized_cluster(named.as_str()?)).filter(|named| !named.is_empty())
}

/// Whether a Runner reports that it is of another cluster than `cluster`.
pub fn reports_another_cluster(host_info: &Value, cluster: &str) -> bool {
    reported_cluster(host_info).is_some_and(|named| named != normalized_cluster(cluster))
}

/// Whether a Runner reports that it runs inside `cluster` (`isInClusterPostureForCluster`).
pub fn reports_to_be_in(host_info: &Value, cluster: &str) -> bool {
    let posture = host_info.get("kubernetes");
    posture.and_then(|posture| posture.get("inCluster")) == Some(&Value::Bool(true))
        && reported_cluster(host_info).is_some_and(|named| named == normalized_cluster(cluster))
}

/// Whether a Runner is the one that the Kubernetes agent chart installed in `cluster`, which
/// alone reaches it (`RunnerService.isKubernetesAgentRunnerOfCluster`): by the name that only a
/// registration writes, unless it reports another cluster, or by what it reports. A cluster of
/// no name has none.
pub fn is_kubernetes_agent_runner_of(name: &str, host_info: &Value, cluster: &str) -> bool {
    let cluster = js::trim(cluster);
    if !is_kubernetes_agent_name(name) {
        return reports_to_be_in(host_info, cluster);
    }
    !cluster.is_empty()
        && js::trim(name).to_lowercase() == kubernetes_agent_runner_name(cluster).to_lowercase()
        && !reports_another_cluster(host_info, cluster)
}

fn validate_runner_key(raw: &str) -> Result<String, DbError> {
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return Err(DbError::BadData("Runner key cannot be empty.".to_string()));
    }
    if is_shipped_secret_value(Some(trimmed)) {
        return Err(DbError::BadData(
            "Runner key cannot be a placeholder or shipped example value.".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

async fn clear_sibling_project_defaults(
    ctx: HookContext<'_>,
    project_id: &str,
    keep_ids: &[String],
) -> Result<(), DbError> {
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert("isProjectDefault".to_string(), Value::Bool(true));

    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let siblings = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;

    let to_clear: Vec<String> = siblings
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str).map(String::from))
        .filter(|id| !keep_ids.iter().any(|keep| keep.eq_ignore_ascii_case(id)))
        .collect();

    if to_clear.is_empty() {
        return Ok(());
    }

    let mut clear_query = Map::new();
    clear_query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": to_clear }),
    );
    let mut data = PgRow::new();
    data.insert("isProjectDefault".to_string(), Value::Bool(false));

    ctx.service
        .update_by(
            ctx.table,
            UpdateBy::new(clear_query, data, InteractionProps::root_no_hooks()),
        )
        .await?;
    Ok(())
}

/// Whether the caller may read a Runner's key (`RunnerService.mayReadKey`): its column's read
/// list, Project Owner, Project Admin and Runbook Admin. OneUptime's own creates - a Kubernetes
/// agent's registration, the bundled global Runner - and a master admin may.
pub fn may_read_runner_key(props: &InteractionProps, project_id: Option<&str>) -> bool {
    holds_column_permission(
        props,
        project_id,
        "Runner",
        "key",
        DatabaseRequestType::Read,
    )
}

/// A Runner created with a key its creator chose is created by somebody who may read a Runner's
/// key (`RunnerService.assertMayChooseKey`): choosing a key is knowing it, and whoever knows it
/// runs a Runner of their own as this one, sent every job and secret this one is. An empty key is
/// no key: one is made.
fn assert_may_choose_runner_key(
    key: Option<&Value>,
    props: &InteractionProps,
    project_id: Option<&str>,
) -> Result<(), DbError> {
    let chosen = match key {
        Some(Value::String(text)) => !js::trim(text).is_empty(),
        None | Some(Value::Null) => false,
        Some(_) => true,
    };
    if !chosen || may_read_runner_key(props, project_id) {
        return Ok(());
    }
    Err(DbError::BadData(column_write_refusal(
        DatabaseRequestType::Create,
        "Runner",
        "key",
        &column_permissions("Runner", "key", DatabaseRequestType::Read),
    )))
}

/// Only somebody who edits Runners makes a new one the project's default, which every runbook
/// step that picks no Runner runs on (`RunnerService.assertMayCreateAsProjectDefault`): the
/// column's update list. Create Runner alone, like a Project Member, may not.
fn assert_may_create_as_project_default(
    is_project_default: bool,
    props: &InteractionProps,
    project_id: Option<&str>,
) -> Result<(), DbError> {
    if !is_project_default
        || holds_column_permission(
            props,
            project_id,
            "Runner",
            "isProjectDefault",
            DatabaseRequestType::Update,
        )
    {
        return Ok(());
    }
    Err(DbError::BadData(column_write_refusal(
        DatabaseRequestType::Create,
        "Runner",
        "isProjectDefault",
        &column_permissions("Runner", "isProjectDefault", DatabaseRequestType::Update),
    )))
}

#[async_trait]
impl ModelHooks for RunnerHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = create_by
            .data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let is_k8s_agent_name = is_kubernetes_agent_name(name);
        let is_k8s_agent_row =
            is_kubernetes_agent_runner_row(Some(name), create_by.data.get("hostInfo"));

        if !create_by.props.is_root && is_k8s_agent_name {
            return Err(DbError::BadData(
                "Runner names starting with 'kubernetes-agent/' are reserved for Kubernetes AI agents."
                    .to_string(),
            ));
        }

        let is_global = create_by
            .data
            .get("isGlobalRunner")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let project_id = read_consistent(&create_by.data, &["projectId", "project"], "Project")?;
        let can_run_ai = create_by
            .data
            .get("canRunAiCommands")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_project_default = create_by
            .data
            .get("isProjectDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if is_global {
            if project_id.is_some() {
                return Err(DbError::BadData(
                    "Global runners cannot belong to a project.".to_string(),
                ));
            }
            if can_run_ai {
                return Err(DbError::BadData(
                    "Global runners cannot have canRunAiCommands enabled.".to_string(),
                ));
            }
            if is_project_default {
                return Err(DbError::BadData(
                    "Global runners cannot be set as the project default runner.".to_string(),
                ));
            }
            if !create_by.data.contains_key("canRunRunbooks")
                || create_by
                    .data
                    .get("canRunRunbooks")
                    .is_some_and(Value::is_null)
            {
                create_by
                    .data
                    .insert("canRunRunbooks".to_string(), Value::Bool(true));
            }
        } else if project_id.is_none() && create_by.props.normalized_tenant_id().is_none() {
            return Err(DbError::BadData(
                "Project ID is required when creating a project runner.".to_string(),
            ));
        }

        let caller_project = project_id
            .clone()
            .or_else(|| create_by.props.normalized_tenant_id());
        assert_may_create_as_project_default(
            is_project_default,
            &create_by.props,
            caller_project.as_deref(),
        )?;
        assert_may_choose_runner_key(
            create_by.data.get("key"),
            &create_by.props,
            caller_project.as_deref(),
        )?;

        let effective_can_run_runbooks = create_by
            .data
            .get("canRunRunbooks")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        if is_project_default {
            if is_k8s_agent_row {
                return Err(DbError::BadData(
                    "Kubernetes AI agent runners cannot be set as the project default runner."
                        .to_string(),
                ));
            }
            if !effective_can_run_runbooks {
                return Err(DbError::BadData(
                    "A project default runner must have canRunRunbooks enabled.".to_string(),
                ));
            }
        }

        match create_by.data.get("key") {
            Some(Value::String(s)) if !js::trim(s).is_empty() => {
                let validated = validate_runner_key(s)?;
                create_by
                    .data
                    .insert("key".to_string(), Value::String(validated));
            }
            Some(Value::String(_)) | Some(Value::Null) | None => {
                create_by
                    .data
                    .insert("key".to_string(), Value::String(Uuid::new_v4().to_string()));
            }
            Some(_) => {
                return Err(DbError::BadData("Runner key must be a string.".to_string()));
            }
        }

        if create_by
            .data
            .get("agentVersion")
            .and_then(Value::as_str)
            .map(js::trim)
            .unwrap_or("")
            .is_empty()
        {
            create_by.data.insert(
                "agentVersion".to_string(),
                Value::String("1.0.0".to_string()),
            );
        }

        if create_by
            .data
            .get("connectionStatus")
            .and_then(Value::as_str)
            .map(js::trim)
            .unwrap_or("")
            .is_empty()
        {
            create_by.data.insert(
                "connectionStatus".to_string(),
                Value::String("disconnected".to_string()),
            );
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let is_default = created
            .get("isProjectDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_default {
            if let (Some(project_id), Some(id)) = (
                created.get("projectId").and_then(Value::as_str),
                created.get("_id").and_then(Value::as_str),
            ) {
                clear_sibling_project_defaults(ctx, project_id, &[id.to_string()]).await?;
            }
        }
        // The answer of a create is the row it saved, key and all: the key is taken off it for
        // anyone who may not read it (`RunnerService.create`). They set the Runner up with
        // somebody who may, as the Runners page says.
        let project_id = created
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| on_create.create_by.props.normalized_tenant_id());
        if !may_read_runner_key(&on_create.create_by.props, project_id.as_deref()) {
            created.remove("key");
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(key_val) = update_by.data.get("key") {
            let Some(key_str) = key_val.as_str() else {
                return Err(DbError::BadData(
                    "Runner key must be a non-empty string.".to_string(),
                ));
            };
            let validated = validate_runner_key(key_str)?;
            update_by
                .data
                .insert("key".to_string(), Value::String(validated));
        }

        if update_by.data.contains_key("isGlobalRunner")
            || update_by.data.contains_key("projectId")
            || update_by.data.contains_key("project")
        {
            return Err(DbError::BadData(
                "isGlobalRunner and projectId cannot be changed after a runner is created."
                    .to_string(),
            ));
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("hostInfo".to_string(), Value::Bool(true)),
            ("isGlobalRunner".to_string(), Value::Bool(true)),
            ("isProjectDefault".to_string(), Value::Bool(true)),
            ("canRunRunbooks".to_string(), Value::Bool(true)),
            ("canRunAiCommands".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let is_name_written = update_by.data.contains_key("name");
        let new_name = update_by.data.get("name").and_then(Value::as_str);
        let new_host_info = update_by.data.get("hostInfo");
        let new_default = update_by
            .data
            .get("isProjectDefault")
            .and_then(Value::as_bool);
        let new_can_run_runbooks = update_by
            .data
            .get("canRunRunbooks")
            .and_then(Value::as_bool);
        let new_can_run_ai = update_by
            .data
            .get("canRunAiCommands")
            .and_then(Value::as_bool);

        let mut snapshots = Vec::with_capacity(rows.len());

        for row in &rows {
            let Some(id) = row.get("_id").and_then(Value::as_str) else {
                continue;
            };
            let existing_name = row.get("name").and_then(Value::as_str).unwrap_or("");
            let existing_host_info = row.get("hostInfo");
            let existing_is_k8s_name = is_kubernetes_agent_name(existing_name);
            let existing_global = row
                .get("isGlobalRunner")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let existing_default = row
                .get("isProjectDefault")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let existing_runbooks = row
                .get("canRunRunbooks")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let existing_ai = row
                .get("canRunAiCommands")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let effective_name = new_name.unwrap_or(existing_name);
            let renames = is_name_written && new_name != Some(existing_name);
            let effective_is_k8s_name = is_kubernetes_agent_name(effective_name);
            let is_k8s_agent_row =
                is_kubernetes_agent_runner_row(Some(existing_name), existing_host_info)
                    || is_kubernetes_agent_runner_row(
                        Some(effective_name),
                        new_host_info.or(existing_host_info),
                    );
            let effective_default = new_default.unwrap_or(existing_default);
            let effective_runbooks = new_can_run_runbooks.unwrap_or(existing_runbooks);
            let effective_ai = new_can_run_ai.unwrap_or(existing_ai);

            if !update_by.props.is_root {
                if renames && existing_is_k8s_name {
                    return Err(DbError::BadData(format!(
                        "Runner \"{existing_name}\" is the in-cluster Runner the Kubernetes agent chart registered, and its name is how OneUptime recognises it, so it cannot be renamed. Use its description instead."
                    )));
                }
                if renames && effective_is_k8s_name {
                    return Err(DbError::BadData(
                        "Runner names starting with 'kubernetes-agent/' are reserved for Kubernetes AI agents."
                            .to_string(),
                    ));
                }
                if is_k8s_agent_row && new_can_run_runbooks == Some(true) {
                    return Err(DbError::BadData(
                        "Kubernetes AI agent runners cannot have canRunRunbooks enabled."
                            .to_string(),
                    ));
                }
            }

            if existing_global && effective_ai {
                return Err(DbError::BadData(
                    "Global runners cannot have canRunAiCommands enabled.".to_string(),
                ));
            }

            if effective_default {
                if existing_global {
                    return Err(DbError::BadData(
                        "Global runners cannot be set as the project default runner.".to_string(),
                    ));
                }
                if is_k8s_agent_row {
                    return Err(DbError::BadData(
                        "Kubernetes AI agent runners cannot be set as the project default runner."
                            .to_string(),
                    ));
                }
                if !effective_runbooks {
                    return Err(DbError::BadData(
                        "A project default runner must have canRunRunbooks enabled.".to_string(),
                    ));
                }
            }

            snapshots.push(RunnerTargetSnapshot {
                id: id.to_string(),
                project_id: row
                    .get("projectId")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                is_global_runner: existing_global,
            });
        }

        let capabilities_changed = update_by.data.contains_key("canRunRunbooks")
            || update_by.data.contains_key("canRunAiCommands");
        let set_project_default = new_default == Some(true);

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(RunnerUpdateCarry {
                targets: snapshots,
                capabilities_changed,
                set_project_default,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let carry = on_update.carry_forward.get::<RunnerUpdateCarry>().cloned();

        let mut ids_to_invalidate: BTreeSet<String> =
            updated_ids.iter().map(ToString::to_string).collect();

        if let Some(carry) = carry {
            if carry.set_project_default {
                let mut by_project: Map<String, Value> = Map::new();
                for target in &carry.targets {
                    if let Some(pid) = &target.project_id {
                        by_project
                            .entry(pid.clone())
                            .or_insert_with(|| Value::Array(Vec::new()));
                        if let Some(Value::Array(arr)) = by_project.get_mut(pid) {
                            arr.push(Value::String(target.id.clone()));
                        }
                    }
                }
                for (pid, arr_val) in by_project {
                    let keep: Vec<String> = arr_val
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect();
                    clear_sibling_project_defaults(ctx, &pid, &keep).await?;
                }
            }

            for target in &carry.targets {
                ids_to_invalidate.insert(target.id.clone());
            }

            if carry.capabilities_changed {
                if let Some(cache) = self.cache.as_deref() {
                    for target in &carry.targets {
                        let scope = if target.is_global_runner {
                            "global".to_string()
                        } else {
                            format!("runner:{}", target.id)
                        };
                        notify_runner_job_pending(cache, &scope).await;
                    }
                }
            }
        }

        let ids_vec: Vec<String> = ids_to_invalidate.into_iter().collect();
        self.invalidate_auth_cache(&ids_vec).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let ids: Vec<String> = rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str).map(String::from))
            .collect();

        if !delete_by.props.is_root
            && ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(BUNDLED_GLOBAL_RUNNER_ID))
        {
            return Err(DbError::BadData(
                "The bundled global runner cannot be deleted.".to_string(),
            ));
        }

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ids),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut all_ids: BTreeSet<String> = deleted_ids.iter().map(ToString::to_string).collect();
        if let Some(carried) = on_delete.carry_forward.get::<Vec<String>>() {
            all_ids.extend(carried.iter().cloned());
        }
        let ids_vec: Vec<String> = all_ids.into_iter().collect();
        self.invalidate_auth_cache(&ids_vec).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kubernetes_agent_runner_is_told_by_its_name_or_its_posture() {
        assert!(is_kubernetes_agent_runner_row(
            Some(" Kubernetes-Agent/prod "),
            None
        ));
        assert!(!is_kubernetes_agent_runner_row(
            Some("kubernetes-agent"),
            None
        ));
        assert!(!is_kubernetes_agent_runner_row(Some("my-runner"), None));
        let in_cluster = json!({"kubernetes": {"inCluster": true, "clusterIdentifier": "prod"}});
        assert!(is_kubernetes_agent_runner_row(
            Some("my-runner"),
            Some(&in_cluster)
        ));
        let blank = json!({"kubernetes": {"inCluster": true, "clusterIdentifier": "  "}});
        assert!(!is_kubernetes_agent_runner_row(None, Some(&blank)));
        let outside = json!({"kubernetes": {"inCluster": false, "clusterIdentifier": "prod"}});
        assert!(!is_kubernetes_agent_runner_row(None, Some(&outside)));
        let older_markers = json!({"agentPosture": {}, "kind": "kubernetes-agent"});
        assert!(!is_kubernetes_agent_runner_row(
            Some("oneuptime-k8s-ai-agent:x"),
            Some(&older_markers)
        ));
    }
}
