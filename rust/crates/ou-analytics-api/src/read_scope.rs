//! Whose rows of an analytics table a caller may read or change, worked out
//! as Node's analytics permission checks work it out
//! (`ModelPermission.getReadScope` and `addTenantScopeToQuery`): from the
//! caller's permission rows in each project, and from Postgres for what those
//! rows name - the resources a grant's or a block's labels are on, the
//! resources the caller or an Owned grant's team owns, and the company AI tool
//! services whose conversations only owners and admins read
//! (`LlmConversationPrivacy`).
//!
//! A grant over the whole project reads every resource, so a caller holding
//! one looks nothing up; only a caller narrowed to labels or to what it owns,
//! or blocked from some labels, does.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::ai_tool_services;
use ou_db_pg::metadata::{find_relation, find_table, join_table_columns};
use ou_db_pg::{
    HeldPermissions, InteractionProps, OwnerTableEntry, OwnerTableRegistry, PermissionScope,
    UserPermission,
};
use ou_schema_ir::ChTableDescriptor;
use serde_json::Map;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audience_scope::{left_out_of, names_cloud_accounts, CLOUD_ACCOUNT};
use crate::caller::caller_of;
use crate::scope::{
    authorize_and_scope_query, check_table_billing_permissions, check_table_level_permissions,
    denied_columns_for_table, granting_table_permissions, may_operate_on_table,
    owned_through_for_table, required_table_permissions, table_wildcard, CallerContext,
    OperationKind, OwnedThroughSpec, ProjectReadScope, TelemetryReadScope, TelemetryServiceFilter,
};
use crate::AnalyticsApiError;

/// Who may always read a company AI tool's conversations
/// (`LLM_CONVERSATION_ADMIN_PERMISSIONS`).
pub const LLM_CONVERSATION_ADMIN_PERMISSIONS: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];

/// How long a project's restricted AI services are kept (`CACHE_TTL_MS`).
const AI_SERVICES_TTL: Duration = Duration::from_secs(30);

/// How many projects' restricted AI services are kept (`MAX_CACHED_PROJECTS`).
const AI_SERVICES_CACHED_PROJECTS: u64 = 10_000;

/// A resource table whose rows carry labels in a join table (`<Table>Label`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelledTable {
    /// Resource table name (e.g. `"CloudAccount"`, `"Service"`).
    pub table_name: String,
    /// Many-to-many join table holding its labels (e.g. `"CloudAccountLabel"`).
    pub join_table: String,
    /// Column on `join_table` naming the resource (e.g. `"cloudAccountId"`).
    pub source_fk: String,
    /// Column on `join_table` naming the label (e.g. `"labelId"`).
    pub target_fk: String,
}

impl LabelledTable {
    /// Label table metadata for an `OwnerTableRegistry` entry.
    pub fn from_owner(entry: &OwnerTableEntry) -> Self {
        Self {
            table_name: entry.table_name.to_string(),
            join_table: format!("{}Label", entry.table_name),
            source_fk: entry.fk_column.to_string(),
            target_fk: "labelId".to_string(),
        }
    }

    /// Label table metadata for `table_name`, from `OwnerTableRegistry` when registered or from
    /// Schema-IR's `@TableAccessControl` relation for labelled tables without owner tables (such
    /// as `CloudAccount` -> `CloudAccountLabel`).
    pub fn for_table(table_name: &str) -> Option<Self> {
        if let Some(entry) = OwnerTableRegistry::ALL
            .iter()
            .find(|entry| entry.table_name == table_name)
        {
            return Some(Self::from_owner(entry));
        }
        let table = find_table(table_name)?;
        let col = table.access_control_column?;
        let rel = find_relation(table, col)?;
        let join_table = rel.join_table?;
        let (source_fk, target_fk) = join_table_columns(table, rel);
        Some(Self {
            table_name: table.table_name.to_string(),
            join_table: join_table.to_string(),
            source_fk,
            target_fk,
        })
    }
}

/// What Postgres says about the resources a caller's rows name.
#[async_trait]
pub trait ResourceScopeStore: Send + Sync {
    /// The resources of `owner`'s kind in `project_id` that `user_id`, or one
    /// of `team_ids`, owns (the kind's `*OwnerUser` and `*OwnerTeam` rows).
    async fn owned_ids(
        &self,
        owner: &OwnerTableEntry,
        project_id: &str,
        user_id: Option<&str>,
        team_ids: &[String],
    ) -> Result<Vec<String>, String>;

    /// The resources of `kind` in `project_id` that carry one of `label_ids`.
    async fn labelled_ids(
        &self,
        kind: &LabelledTable,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<Vec<String>, String>;

    /// The resources of `kind` in `project_id` that a block with `label_ids` keeps from somebody:
    /// those that carry one of the labels, and the deleted ones that carried one, as their
    /// telemetry is kept longer than they are.
    async fn blocked_ids(
        &self,
        kind: &LabelledTable,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<Vec<String>, String>;

    /// The project's services whose conversations only its owners and admins read
    /// ([`ai_tool_services::restricted_ai_services`]), lowercased, each once, sorted.
    async fn restricted_ai_services(&self, project_id: &str) -> Result<Vec<String>, String>;

    /// Underlying PostgreSQL pool when backed by Postgres (used by audit log
    /// per-record PostgreSQL authorization and related-record name lookups).
    fn pg_pool(&self) -> Option<&PgPool> {
        None
    }
}

/// [`ResourceScopeStore`] over the Postgres database Node's services read.
#[derive(Debug, Clone)]
pub struct PgResourceScopeStore {
    pool: PgPool,
}

impl PgResourceScopeStore {
    /// Reads through `pool`.
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ResourceScopeStore for PgResourceScopeStore {
    async fn owned_ids(
        &self,
        owner: &OwnerTableEntry,
        project_id: &str,
        user_id: Option<&str>,
        team_ids: &[String],
    ) -> Result<Vec<String>, String> {
        let sql = format!(
            r#"SELECT "{fk}"::text FROM "{users}" WHERE "projectId" = $1::uuid AND "userId" = $2::uuid AND "deletedAt" IS NULL
               UNION ALL
               SELECT "{fk}"::text FROM "{teams}" WHERE "projectId" = $1::uuid AND "teamId" = ANY($3::uuid[]) AND "deletedAt" IS NULL"#,
            fk = owner.fk_column,
            users = owner.owner_user_table,
            teams = owner.owner_team_table,
        );
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(user_id)
            .bind(team_ids)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    /// A kind's labels are kept in its label join table (`<Kind>Label`), whose rows name the
    /// resource by `source_fk` and the label by `target_fk`. A deleted label is on nothing, as a
    /// filter through the relation reads it (`QueryHelper.anyOfEntitiesInManyToMany`).
    async fn labelled_ids(
        &self,
        kind: &LabelledTable,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        let sql = format!(
            r#"SELECT r."_id"::text FROM "{table}" r
               WHERE r."projectId" = $1::uuid AND r."deletedAt" IS NULL
                 AND r."_id" IN (
                   SELECT j."{source_fk}" FROM "{join_table}" j WHERE j."{target_fk}" IN (
                     SELECT l."_id" FROM "Label" l WHERE l."_id" = ANY($2::uuid[]) AND l."deletedAt" IS NULL))"#,
            table = kind.table_name,
            join_table = kind.join_table,
            source_fk = kind.source_fk,
            target_fk = kind.target_fk,
        );
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(label_ids)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    /// A resource that is only marked as deleted still has its labels. Of one whose row is gone,
    /// they are written down ([`ou_db_pg::deleted_resource_limits`]).
    async fn blocked_ids(
        &self,
        kind: &LabelledTable,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        let sql = format!(
            r#"WITH labels AS (
                 SELECT l."_id" FROM "Label" l WHERE l."_id" = ANY($2::uuid[]) AND l."deletedAt" IS NULL)
               SELECT r."_id"::text FROM "{table}" r
                WHERE r."projectId" = $1::uuid AND r."_id" IN (
                  SELECT j."{source_fk}" FROM "{join_table}" j
                   WHERE j."{target_fk}" IN (SELECT "_id" FROM labels))
               UNION
               SELECT d."resource_id"::text FROM "ou_deleted_resources" d
                WHERE d."project_id" = $1::uuid AND d."kind" = $3 AND d."resource_id" IN (
                  SELECT c."resource_id" FROM "ou_deleted_resource_labels" c
                   WHERE c."label_id" IN (SELECT "_id" FROM labels))"#,
            table = kind.table_name,
            join_table = kind.join_table,
            source_fk = kind.source_fk,
            target_fk = kind.target_fk,
        );
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(label_ids)
            .bind(&kind.table_name)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    async fn restricted_ai_services(&self, project_id: &str) -> Result<Vec<String>, String> {
        let project = Uuid::parse_str(project_id).map_err(|e| e.to_string())?;
        let services = ai_tool_services::restricted_ai_services(&self.pool, project)
            .await
            .map_err(|e| e.to_string())?;
        Ok(services.iter().map(Uuid::to_string).collect())
    }

    fn pg_pool(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }
}

/// What a caller's rows say about a set of permissions, before anything is
/// looked up (`ModelPermission.getReadGrants`).
#[derive(Debug, Default)]
pub(crate) struct ReadGrants {
    /// Labels a block on one of the permissions is limited to.
    pub(crate) blocked_label_ids: Vec<String>,
    /// Whether a granting row reaches the whole project.
    pub(crate) is_project_wide: bool,
    /// Whether a granting row is limited to what the caller owns.
    pub(crate) has_owned_grant: bool,
    /// The teams of those Owned rows.
    pub(crate) owned_team_ids: Vec<String>,
    /// The labels of the granting rows not limited to what the caller owns.
    pub(crate) granted_label_ids: Vec<String>,
}

/// The distinct labels of `rows`, sorted.
fn labels_of<'a>(rows: impl Iterator<Item = &'a UserPermission>) -> Vec<String> {
    rows.flat_map(|row| row.label_ids.iter().cloned())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect()
}

impl ReadGrants {
    /// What `held`'s rows grant and block of `op` on `table`.
    fn of(held: &HeldPermissions, table: &ChTableDescriptor, op: OperationKind) -> Self {
        let list = required_table_permissions(table, op);
        // A block with labels on the wildcard takes away what the wildcard
        // grants, while none of the table's own permissions reaches the whole
        // project (`HeldPermissionsUtil.getLabelBlockingPermissions`).
        let mut blocking = list.clone();
        if let Some(wildcard) = table_wildcard(table, op) {
            if !list.is_empty()
                && !list.iter().any(|p| p == wildcard)
                && held.allowed.contains(wildcard)
                && !held.blocked.contains(wildcard)
                && !list.iter().any(|p| held.allowed_project_wide.contains(p))
            {
                blocking.push(wildcard.to_string());
            }
        }
        let granting = granting_table_permissions(table, op, &permissions_of(held).1);
        Self::of_permissions(
            held,
            |permission| granting.iter().any(|p| p == permission),
            |permission| blocking.iter().any(|p| p == permission),
        )
    }

    /// What `held`'s rows grant under the permissions `grants` names, and take
    /// away under those `blocks` names.
    pub(crate) fn of_permissions(
        held: &HeldPermissions,
        grants: impl Fn(&str) -> bool,
        blocks: impl Fn(&str) -> bool,
    ) -> Self {
        let blocking = held
            .rows
            .iter()
            .filter(|row| row.is_block_row() && blocks(&row.permission));
        let granting: Vec<&UserPermission> = held
            .rows
            .iter()
            .filter(|row| !row.is_block_row() && grants(&row.permission))
            .collect();
        let owned: Vec<&UserPermission> = granting
            .iter()
            .copied()
            .filter(|row| row.scope == Some(PermissionScope::Owned))
            .collect();
        let mut owned_team_ids: Vec<String> = Vec::new();
        for team in owned.iter().filter_map(|row| row.team_id.as_deref()) {
            if !owned_team_ids.iter().any(|t| t.eq_ignore_ascii_case(team)) {
                owned_team_ids.push(team.to_string());
            }
        }
        Self {
            blocked_label_ids: labels_of(blocking),
            is_project_wide: granting.iter().any(|row| row.is_project_wide()),
            has_owned_grant: !owned.is_empty(),
            owned_team_ids,
            granted_label_ids: labels_of(
                granting
                    .iter()
                    .copied()
                    .filter(|row| row.scope != Some(PermissionScope::Owned)),
            ),
        }
    }
}

/// The kinds of resource a caller's grants are looked up in.
#[derive(Debug)]
pub(crate) struct ResourceKinds {
    /// Those with user/team owner tables.
    owners: Vec<&'static OwnerTableEntry>,
    /// Those whose rows carry labels.
    labelled: Vec<LabelledTable>,
    /// Whether what no resource owns, which carries the project's ID, is read
    /// too: it belongs to the project, which an Owned grant reaches.
    includes_project: bool,
}

impl ResourceKinds {
    /// Those a table's rows can name: its parent model alone (even when it carries labels
    /// without user/team owner tables, such as `CloudAccount` for `CloudCostV1`), or every kind
    /// that can own telemetry (`ModelPermission.getOwnerTypesOfRead`).
    fn of_table(owned: &OwnedThroughSpec) -> Self {
        if owned.only_parent_models {
            return Self {
                includes_project: owned.include_project_scope,
                ..Self::only(owned.parent_model)
            };
        }
        let owners: Vec<&'static OwnerTableEntry> = OwnerTableRegistry::ALL
            .iter()
            .filter(|entry| entry.can_own_telemetry)
            .collect();
        Self {
            labelled: owners
                .iter()
                .copied()
                .map(LabelledTable::from_owner)
                .collect(),
            owners,
            includes_project: owned.include_project_scope,
        }
    }

    /// One kind of resource alone, such as `RumApplication`.
    pub(crate) fn only(table_name: &str) -> Self {
        Self {
            owners: OwnerTableRegistry::ALL
                .iter()
                .filter(|entry| entry.table_name == table_name)
                .collect(),
            labelled: LabelledTable::for_table(table_name).into_iter().collect(),
            includes_project: false,
        }
    }

    /// The resources of these kinds in `project` that `user`, or one of `team_ids`, owns.
    async fn owned_by(
        &self,
        store: &dyn ResourceScopeStore,
        project: &str,
        user: Option<&str>,
        team_ids: &[String],
    ) -> Result<BTreeSet<String>, AnalyticsApiError> {
        let mut ids = BTreeSet::new();
        for kind in &self.owners {
            ids.extend(
                store
                    .owned_ids(kind, project, user, team_ids)
                    .await
                    .map_err(AnalyticsApiError::Internal)?,
            );
        }
        Ok(ids)
    }

    /// The resources of these kinds in `project` that carry one of `label_ids`.
    async fn labelled(
        &self,
        store: &dyn ResourceScopeStore,
        project: &str,
        label_ids: &[String],
    ) -> Result<BTreeSet<String>, AnalyticsApiError> {
        let mut ids = BTreeSet::new();
        if label_ids.is_empty() {
            return Ok(ids);
        }
        for kind in &self.labelled {
            ids.extend(
                store
                    .labelled_ids(kind, project, label_ids)
                    .await
                    .map_err(AnalyticsApiError::Internal)?,
            );
        }
        Ok(ids)
    }

    /// The resources of these kinds in `project` that a block with `label_ids` takes away, the
    /// deleted ones among them.
    async fn blocked(
        &self,
        store: &dyn ResourceScopeStore,
        project: &str,
        label_ids: &[String],
    ) -> Result<BTreeSet<String>, AnalyticsApiError> {
        let mut ids = BTreeSet::new();
        if label_ids.is_empty() {
            return Ok(ids);
        }
        for kind in &self.labelled {
            ids.extend(
                store
                    .blocked_ids(kind, project, label_ids)
                    .await
                    .map_err(AnalyticsApiError::Internal)?,
            );
        }
        Ok(ids)
    }

    /// The resources of these kinds in `project` that `grants`, held by `user`, reach: a grant
    /// over the whole project every one, a label grant those carrying its labels, an Owned grant
    /// those `user` or the grant's own teams own - less those a block with labels takes away,
    /// whatever else is held (`ModelPermission.getReadScope`). What a label or an owner grants
    /// ends when the resource is deleted. What a block takes away does not.
    pub(crate) async fn in_reach(
        &self,
        store: &dyn ResourceScopeStore,
        project: &str,
        user: Option<&str>,
        grants: &ReadGrants,
    ) -> Result<TelemetryReadScope, AnalyticsApiError> {
        let blocked = self
            .blocked(store, project, &grants.blocked_label_ids)
            .await?;
        if grants.is_project_wide {
            return Ok(TelemetryReadScope {
                readable_ids: None,
                blocked_ids: blocked.into_iter().collect(),
            });
        }
        let mut readable: BTreeSet<String> = BTreeSet::new();
        if grants.has_owned_grant {
            readable.extend(
                self.owned_by(store, project, user, &grants.owned_team_ids)
                    .await?,
            );
            if self.includes_project {
                readable.insert(project.to_string());
            }
        }
        readable.extend(
            self.labelled(store, project, &grants.granted_label_ids)
                .await?,
        );
        Ok(TelemetryReadScope {
            readable_ids: Some(
                readable
                    .into_iter()
                    .filter(|id| !blocked.contains(id))
                    .collect(),
            ),
            blocked_ids: blocked.into_iter().collect(),
        })
    }

    /// [`Self::in_reach`] for one resource whose labels are known: whether `grants`, held by
    /// `user`, reach the resource `id` in `project` that carries `label_ids`. Who owns it is
    /// looked up only when an Owned grant is all that could.
    pub(crate) async fn reaches(
        &self,
        store: &dyn ResourceScopeStore,
        (project, user): (&str, Option<&str>),
        grants: &ReadGrants,
        id: &str,
        label_ids: &[String],
    ) -> Result<bool, AnalyticsApiError> {
        let own: BTreeSet<String> = label_ids
            .iter()
            .map(|label| label.to_ascii_lowercase())
            .collect();
        let carries_one_of = |labels: &[String]| {
            let mut labels = labels.iter();
            labels.any(|label| own.contains(&label.trim().to_ascii_lowercase()))
        };
        if carries_one_of(&grants.blocked_label_ids) {
            return Ok(false);
        }
        if grants.is_project_wide || carries_one_of(&grants.granted_label_ids) {
            return Ok(true);
        }
        if !grants.has_owned_grant {
            return Ok(false);
        }
        let owned = self
            .owned_by(store, project, user, &grants.owned_team_ids)
            .await?;
        Ok(owned.iter().any(|own| own.eq_ignore_ascii_case(id)))
    }
}

/// One project's rows, held as the checks weigh them.
fn held_of(rows: &[UserPermission]) -> HeldPermissions {
    HeldPermissions::from_rows(rows, &[])
}

/// The permissions `held` grants and blocks table-wide.
fn permissions_of(held: &HeldPermissions) -> (BTreeSet<String>, BTreeSet<String>) {
    (
        held.allowed.iter().cloned().collect(),
        held.blocked.iter().cloned().collect(),
    )
}

/// Works out read scopes, looking up what the caller's rows name through a
/// [`ResourceScopeStore`].
pub struct ReadScopes {
    store: Arc<dyn ResourceScopeStore>,
    ai_services: LocalCacheBackend,
    is_billing_enabled: bool,
}

impl fmt::Debug for ReadScopes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadScopes").finish_non_exhaustive()
    }
}

/// Whose telemetry someone may read, table by table, for OneUptime AI to hold what a tool reads
/// to it when it runs one again for them (`ou_ai::TelemetryReadScopes`, #14462): the scope
/// [`ReadScopes::scope_to_table`] works out for them, less the company AI tool conversations
/// only owners and admins read; nothing of a table they may not read at all.
#[async_trait]
impl ou_ai::TelemetryReadScopes for ReadScopes {
    async fn read_scope(
        &self,
        props: &ou_db_pg::InteractionProps,
        table: &str,
    ) -> Result<ou_ai::TelemetryScope, String> {
        let descriptor = ou_schema_ir::find_ch_table(table)
            .ok_or_else(|| format!("{table} is not a telemetry table."))?;
        if let Some(audience) = props.audience() {
            return Ok(ou_ai::TelemetryScope::of_audience(audience, table));
        }
        if props.is_root || props.is_master_admin {
            return Ok(ou_ai::TelemetryScope::project_wide());
        }
        if props.is_multi_tenant_request {
            // One project's scope is worked out, never several at once.
            return Err("Telemetry is held to one project's resources at a time.".to_string());
        }
        let caller = crate::caller::caller_of(props);
        if check_table_billing_permissions(
            self.is_billing_enabled,
            props.is_root || props.is_master_admin,
            caller.tenant_id.is_some(),
            caller.current_plan,
            caller.is_subscription_unpaid,
            descriptor,
            OperationKind::Read,
        )
        .is_err()
        {
            return Ok(ou_ai::TelemetryScope::nothing());
        }
        let rows = caller
            .tenant_id
            .as_ref()
            .and_then(|project| caller.permission_rows.get(project))
            .map_or(&[][..], Vec::as_slice);
        let (permissions, blocked) = permissions_of(&held_of(rows));
        if !may_operate_on_table(&permissions, &blocked, descriptor, OperationKind::Read) {
            return Ok(ou_ai::TelemetryScope::nothing());
        }
        let caller = self
            .scope_to_table(caller, descriptor, OperationKind::Read)
            .await
            .map_err(|error| error.to_string())?;
        let mut scope = TelemetryReadScope {
            readable_ids: caller.readable_resource_ids.clone(),
            blocked_ids: caller.blocked_resource_ids.clone(),
        };
        if owned_through_for_table(table).is_some_and(|owned| owned.llm_privacy)
            && !caller.may_read_llm_restricted()
        {
            scope = scope.with_blocked_services(&caller.llm_restricted_service_ids);
        }
        Ok(ou_ai::TelemetryScope {
            readable_ids: scope.normalized_readable_ids(),
            blocked_ids: scope.normalized_blocked_ids(),
        })
    }
}

impl ReadScopes {
    /// Looks resources up in `store`.
    pub fn new(store: Arc<dyn ResourceScopeStore>) -> Self {
        Self {
            store,
            ai_services: LocalCacheBackend::new(AI_SERVICES_CACHED_PROJECTS),
            is_billing_enabled: false,
        }
    }

    /// Enables or disables billing plan and unpaid-subscription enforcement
    /// (`BILLING_ENABLED`) for [`ou_ai::TelemetryReadScopes::read_scope`] and [`Self::filter_of`].
    pub fn with_billing_enabled(mut self, enabled: bool) -> Self {
        self.is_billing_enabled = enabled;
        self
    }

    /// Underlying PostgreSQL pool exposed by the backing store, if any.
    pub fn pg_pool(&self) -> Option<&PgPool> {
        self.store.pg_pool()
    }

    /// Whose rows of `table` the person `props` describe may read
    /// (`TelemetryReadAccess.getServiceFilter`), as the filter a query of a
    /// route's own takes. Refuses who may read none of the table.
    pub async fn filter_of(
        &self,
        props: &InteractionProps,
        table: &ChTableDescriptor,
    ) -> Result<TelemetryServiceFilter, AnalyticsApiError> {
        let read = OperationKind::Read;
        let mut caller = self.scope_to_table(caller_of(props), table, read).await?;
        caller.is_billing_enabled = self.is_billing_enabled;
        let scope = authorize_and_scope_query(&caller, table, read, &mut Map::new(), &[])?;
        Ok(scope.to_service_filter(None, None))
    }

    /// `caller`, with what it may reach of `table` for `op` filled in: the
    /// projects of a request across projects that let it, the per-column
    /// denials from `ou-schema-ir`, and the resources of each project it may
    /// read (and change, for a write).
    ///
    /// A caller the table's own check refuses is left as it is, for that
    /// check to refuse ([`crate::scope::authorize_and_scope_query`]): nothing
    /// is looked up for it, as Node looks nothing up before the check.
    pub async fn scope_to_table(
        &self,
        mut caller: CallerContext,
        table: &ChTableDescriptor,
        op: OperationKind,
    ) -> Result<CallerContext, AnalyticsApiError> {
        if caller.is_root || caller.is_master_admin {
            return self.scope_to_audience(caller, table, op).await;
        }
        if caller.is_multi_tenant_query {
            if op.is_write() {
                // Refused as a write across projects.
                return Ok(caller);
            }
            return self.scope_across_projects(caller, table).await;
        }
        let Some(project) = caller.tenant_id.clone() else {
            return Ok(caller);
        };
        let held = held_of(
            caller
                .permission_rows
                .get(&project)
                .map_or(&[][..], Vec::as_slice),
        );
        let (permissions, blocked) = permissions_of(&held);
        let mut ops = vec![OperationKind::Read];
        if op.is_write() {
            ops.push(op);
        }
        if !ops
            .iter()
            .all(|&kind| may_operate_on_table(&permissions, &blocked, table, kind))
        {
            return Ok(caller);
        }
        caller
            .denied_columns
            .extend(denied_columns_for_table(&held, table, op));
        let Some(owned) = owned_through_for_table(table.table_name) else {
            return Ok(caller);
        };
        let user = caller.user_id.clone();
        let read = self
            .scope_in(
                &project,
                user.as_deref(),
                &held,
                table,
                owned,
                OperationKind::Read,
            )
            .await?;
        let mut blocked_ids: BTreeSet<String> = read.blocked_ids.iter().cloned().collect();
        let mut accounts = self
            .blocked_accounts(&project, &held, table, OperationKind::Read)
            .await?;
        if op.is_write() {
            let write = self
                .scope_in(&project, user.as_deref(), &held, table, owned, op)
                .await?;
            blocked_ids.extend(write.blocked_ids);
            accounts.extend(self.blocked_accounts(&project, &held, table, op).await?);
            caller.writable_resource_ids = write.readable_ids;
        }
        caller.readable_resource_ids = read.readable_ids;
        caller.blocked_resource_ids = blocked_ids.into_iter().collect();
        caller.blocked_cloud_account_ids = accounts.into_iter().collect();
        Ok(caller)
    }

    /// OneUptime's own request, or a server admin's. One that reads for an audience is told what
    /// its readers are kept from: the resources set apart from one of them, and what a company's
    /// people wrote to its AI tools (`LlmConversationPrivacy.restrictSystemScope`).
    async fn scope_to_audience(
        &self,
        mut caller: CallerContext,
        table: &ChTableDescriptor,
        op: OperationKind,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let (Some(audience), Some(owned), false) = (
            caller.audience(),
            owned_through_for_table(table.table_name),
            op.is_write(),
        ) else {
            return Ok(caller);
        };
        let project = audience.project_id.to_string();
        let mut left_out = left_out_of(owned, audience);
        if owned.llm_privacy {
            left_out.extend(self.restricted_ai_services(&project).await?);
        }
        caller.blocked_resource_ids = left_out;
        Ok(caller)
    }

    /// A read across projects: each project read on its own, as Node reads it
    /// (`ModelPermission.addTenantScopeToQuery`). A project whose rows may not
    /// read the table is left out (recording its refusal so a read refused in
    /// every project reports the last project's refusal); the rest keep their
    /// own scopes and column denials in `caller.project_scopes`, which
    /// `authorize_and_scope_query` compiles into per-project `OR` branches.
    async fn scope_across_projects(
        &self,
        mut caller: CallerContext,
        table: &ChTableDescriptor,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let owned = owned_through_for_table(table.table_name);
        let user = caller.user_id.clone();
        let mut kept: Vec<String> = Vec::new();
        let mut permissions: BTreeSet<String> = BTreeSet::new();
        let mut project_scopes: BTreeMap<String, ProjectReadScope> = BTreeMap::new();
        let mut last_refusal: Option<String> = None;
        let mut common_denied: Option<BTreeSet<String>> = None;
        let mut any_project_wide = false;
        let mut union_readable: BTreeSet<String> = BTreeSet::new();
        let mut blocked_ids: BTreeSet<String> = BTreeSet::new();

        for project in &caller.allowed_project_ids {
            let held = held_of(
                caller
                    .permission_rows
                    .get(project)
                    .map_or(&[][..], Vec::as_slice),
            );
            if let Err(err) = check_table_level_permissions(&held, table, OperationKind::Read) {
                last_refusal = Some(err.to_string());
                continue;
            }
            let (allowed, _blocked) = permissions_of(&held);
            let denied = denied_columns_for_table(&held, table, OperationKind::Read);
            common_denied = Some(match common_denied {
                None => denied.clone(),
                Some(prev) => prev.intersection(&denied).cloned().collect(),
            });

            let scope = if let Some(owned) = owned {
                self.scope_in(
                    project,
                    user.as_deref(),
                    &held,
                    table,
                    owned,
                    OperationKind::Read,
                )
                .await?
            } else {
                TelemetryReadScope::unrestricted()
            };
            let accounts = self
                .blocked_accounts(project, &held, table, OperationKind::Read)
                .await?;

            blocked_ids.extend(scope.blocked_ids.iter().cloned());
            match &scope.readable_ids {
                None => any_project_wide = true,
                Some(ids) => union_readable.extend(ids.iter().cloned()),
            }

            kept.push(project.clone());
            permissions.extend(allowed);
            project_scopes.insert(
                project.clone(),
                ProjectReadScope {
                    readable_resource_ids: scope.readable_ids,
                    blocked_resource_ids: scope.blocked_ids,
                    blocked_cloud_account_ids: accounts.into_iter().collect(),
                    denied_columns: denied,
                },
            );
        }

        caller.allowed_project_ids = kept;
        caller.permissions = permissions;
        // Each project kept was weighed against its own blocks.
        caller.blocked_permissions = BTreeSet::new();
        caller.project_scopes = project_scopes;
        caller.multi_tenant_refusal = last_refusal;
        if let Some(denied) = common_denied {
            caller.denied_columns.extend(denied);
        }
        caller.readable_resource_ids = if any_project_wide || caller.allowed_project_ids.is_empty()
        {
            None
        } else {
            Some(union_readable.into_iter().collect())
        };
        caller.blocked_resource_ids = blocked_ids.into_iter().collect();
        Ok(caller)
    }

    /// The cloud accounts of `project` that a block with labels on `table` takes away, the deleted
    /// ones among them. None for a table whose rows do not name their account in an attribute.
    async fn blocked_accounts(
        &self,
        project: &str,
        held: &HeldPermissions,
        table: &ChTableDescriptor,
        op: OperationKind,
    ) -> Result<BTreeSet<String>, AnalyticsApiError> {
        if !names_cloud_accounts(table) {
            return Ok(BTreeSet::new());
        }
        let labels = ReadGrants::of(held, table, op).blocked_label_ids;
        ResourceKinds::only(CLOUD_ACCOUNT)
            .blocked(self.store.as_ref(), project, &labels)
            .await
    }

    /// What `held`'s rows in `project` may reach of `table` for `op`
    /// (`ModelPermission.getReadScope`). The table's own check let them in,
    /// so one of them grants `op`.
    async fn scope_in(
        &self,
        project: &str,
        user: Option<&str>,
        held: &HeldPermissions,
        table: &ChTableDescriptor,
        owned: &OwnedThroughSpec,
        op: OperationKind,
    ) -> Result<TelemetryReadScope, AnalyticsApiError> {
        let grants = ReadGrants::of(held, table, op);
        let scope = ResourceKinds::of_table(owned)
            .in_reach(self.store.as_ref(), project, user, &grants)
            .await?;

        // What a company's people wrote to its AI tools is read by owners and
        // admins only (`LlmConversationPrivacy.restrictScope`).
        if owned.llm_privacy && !may_read_ai_conversations(held) {
            return Ok(scope.with_blocked_services(&self.restricted_ai_services(project).await?));
        }
        Ok(scope)
    }

    /// The project's services whose conversations only owners and admins
    /// read, kept for 30 seconds (`LlmConversationPrivacy
    /// .getRestrictedServiceIds`).
    async fn restricted_ai_services(
        &self,
        project: &str,
    ) -> Result<Vec<String>, AnalyticsApiError> {
        let key = project.to_lowercase();
        if let Some(kept) = self
            .ai_services
            .get(&key)
            .await
            .ok()
            .flatten()
            .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        {
            return Ok(kept);
        }
        let restricted = self
            .store
            .restricted_ai_services(project)
            .await
            .map_err(AnalyticsApiError::Internal)?;
        // A cache that failed to keep it looks it up again next time.
        let text = serde_json::Value::from(restricted.clone()).to_string();
        let _ = self.ai_services.set(&key, text, AI_SERVICES_TTL).await;
        Ok(restricted)
    }
}

/// Whether `held` may read every company AI tool's conversations: it holds
/// `ProjectOwner` or `ProjectAdmin`, and no block with no labels on either
/// (`LlmConversationPrivacy.mayReadRestricted`).
fn may_read_ai_conversations(held: &HeldPermissions) -> bool {
    !LLM_CONVERSATION_ADMIN_PERMISSIONS
        .iter()
        .any(|p| held.blocked.contains(*p))
        && LLM_CONVERSATION_ADMIN_PERMISSIONS
            .iter()
            .any(|p| held.allowed.contains(*p))
}
