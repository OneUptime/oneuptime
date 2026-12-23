//! Who may start, and move along, a run linked to an incident, an alert or a maintenance event
//! (Node's `RunbookPrivateRecordAccess`, and the run route's `checkNamedRecordsOf`).
//!
//! - The record a run is linked to is one the person who starts it may read - by its labels, its
//!   owners, a private incident's people - as if they had created the run themselves. One they
//!   may not read is answered as one that does not exist.
//! - A run linked to a private incident or alert is started, and moved along - a step completed
//!   or skipped, the run cancelled - only with the permissions of the teams that own the record,
//!   of the people named as its owners, and of Project Owners and Admins. A run of a record
//!   somebody does not see is answered to them as missing.
//! - The runbook itself is run by whoever's grant to run it reaches it (Node's
//!   `RunbookRunAccess`): a run role's grant through the runbooks it shows - its labels, its
//!   owned scope and any block on a label the runbook carries - and a granular run permission on
//!   every runbook of the project.

use ou_db_pg::record_privacy::{private_record_write_reason, PrivateRecordKind, ALERT, INCIDENT};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgService, PgServiceConfig,
    SqlxPgExecutor, UserGlobalAccessPermission, UserTenantAccessPermission,
};
use ou_model_hooks::cloud_cost_report::holds_any_of;
use ou_model_hooks::runbook::RUNBOOK_RUN_PERMISSIONS;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The roles whose grant runs the runbooks it reaches, and no others
/// (`RUNBOOK_RUN_ROLE_PERMISSIONS`).
const RUNBOOK_RUN_ROLE_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// The grants that start a run of every runbook of the project, being about runs, which carry
/// no labels (`RUNBOOK_RUN_GRANULAR_PERMISSIONS`).
pub(crate) const RUNBOOK_RUN_GRANULAR_PERMISSIONS: [&str; 1] = ["CreateRunbookExecution"];

/// The grants that move along a run of every runbook of the project
/// (`RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS`).
pub(crate) const RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS: [&str; 2] =
    ["CreateRunbookExecution", "EditRunbookExecution"];

/// What somebody is told of a run whose record they do not see.
const RUN_NOT_FOUND_MESSAGE: &str =
    "OneUptime could not find this runbook run. It may have been deleted.";

/// The records a run is linked to.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Linked {
    pub(crate) incident: Option<Uuid>,
    pub(crate) alert: Option<Uuid>,
    pub(crate) scheduled_maintenance: Option<Uuid>,
}

impl Linked {
    /// Those that can be private.
    fn private(self) -> impl Iterator<Item = (PrivateRecordKind, Uuid)> {
        [(INCIDENT, self.incident), (ALERT, self.alert)]
            .into_iter()
            .filter_map(|(kind, id)| Some((kind, id?)))
    }

    /// The run of `project` linked to them, as a create of one names them.
    fn as_run(self, project: Uuid) -> Map<String, Value> {
        [
            ("projectId", Some(project)),
            ("incidentId", self.incident),
            ("alertId", self.alert),
            ("scheduledMaintenanceId", self.scheduled_maintenance),
        ]
        .into_iter()
        .filter_map(|(column, id)| Some((column.to_string(), json!(id?.to_string()))))
        .collect()
    }
}

/// Reads who may do what about the records runs are linked to.
#[derive(Debug)]
pub(crate) struct LinkedRecords(PgService);

/// The runs' table.
const RUNS: &str = "RunbookExecution";

fn no_runs() -> DbError {
    DbError::Database(format!("No table is named {RUNS}."))
}

/// `props` holding only their rows of `permissions` in `project_id` - and every block row - and
/// none of their global permissions (`PropsHoldingOnly.build`): for asking which records one
/// grant reaches.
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
    held.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project_id.to_string()],
        global_permissions: Vec::new(),
    });
    held.user_tenant_access_permission = HashMap::from([(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: access.is_some_and(|access| access.is_sso_sign_in_awaited),
        },
    )]);
    held
}

impl LinkedRecords {
    pub(crate) fn new(pool: PgPool) -> Self {
        let executor = Arc::new(SqlxPgExecutor::new(pool, None));
        Self(PgService::new(executor, PgServiceConfig::default()))
    }

    /// Refuses a run of `project` linked to a record `props` may not read, or to a private one
    /// their permission to start runs does not reach (`assertMayStartFor`).
    pub(crate) async fn check_may_start(
        &self,
        project: Uuid,
        linked: Linked,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let runs = find_table(RUNS).ok_or_else(no_runs)?;
        self.0
            .check_named_records_of(runs, &linked.as_run(project), props)
            .await?;
        for (kind, id) in linked.private() {
            let create = DatabaseRequestType::Create;
            if !self
                .0
                .private_record_reached(runs, create, id, kind, props)
                .await?
            {
                return Err(DbError::NotAuthorized(format!(
                    "You do not have permission to run a runbook for this {}. {}",
                    kind.noun,
                    private_record_write_reason(kind.noun)
                )));
            }
        }
        Ok(())
    }

    /// Whether a grant of `props` that lets them run runbooks reaches the runbook `runbook` of
    /// `project` (`RunbookRunAccess.reaches`): a run role's grant through the runbooks a read
    /// with that role's rows alone finds - its labels, its owned scope and its blocks decide, and
    /// a grant that only shows runbooks widens nothing - or one of the `granular` grants, which
    /// reach every runbook of the project. A master admin is not asked.
    pub(crate) async fn reaches_runbook(
        &self,
        project: Uuid,
        runbook: Uuid,
        props: &InteractionProps,
        granular: &[&str],
    ) -> Result<bool, DbError> {
        if props.is_master_admin || props.is_root {
            return Ok(true);
        }
        let project_id = project.to_string();
        if holds_any_of(props, &project_id, &RUNBOOK_RUN_ROLE_PERMISSIONS) {
            let held = props_holding_only(props, &project_id, &RUNBOOK_RUN_ROLE_PERMISSIONS);
            let runbooks = find_table("Runbook")
                .ok_or_else(|| DbError::Database("No table is named Runbook.".to_string()))?;
            let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
            match self
                .0
                .find_one_by_id(runbooks, runbook, Some(&select), &held)
                .await
            {
                Ok(Some(_)) => return Ok(true),
                Ok(None) | Err(DbError::NotAuthorized(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(holds_any_of(props, &project_id, granular))
    }

    /// Whether `props` may read or reset the webhook secret key of `runbook` in `project`
    /// (Node's `RunbookTriggerAccess.assertMayManageWebhook`):
    /// - Read-only credentials are always refused.
    /// - Root and master admin are allowed.
    /// - Otherwise, the caller must be permitted to update `Runbook.isWebhookEnabled` on this
    ///   specific runbook (honoring table/column update permissions, Read-for-Write, label
    ///   grants/blocks, and `Owned` scope via `RunbookOwnerUser`/`RunbookOwnerTeam`), AND their
    ///   run grant must reach this runbook (`RunbookTriggerAccess.assertMayRunTriggersOf` ->
    ///   `RunbookRunAccess.assertMayStart`).
    pub(crate) async fn check_may_manage_webhook(
        &self,
        project: Uuid,
        runbook: Uuid,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        if props.is_read_only_credential {
            return Ok(false);
        }
        if props.is_master_admin || props.is_root {
            return Ok(true);
        }
        let runbooks = find_table("Runbook")
            .ok_or_else(|| DbError::Database("No table is named Runbook.".to_string()))?;
        let scoped_props = InteractionProps {
            tenant_id: Some(project.to_string()),
            ..props.clone()
        };
        let id_query = Map::from_iter([
            ("_id".to_string(), Value::String(runbook.to_string())),
            ("projectId".to_string(), Value::String(project.to_string())),
        ]);
        let switch_on = Map::from_iter([("isWebhookEnabled".to_string(), Value::Bool(true))]);
        match self
            .0
            .rbac()
            .check_update_permission(runbooks, &id_query, &switch_on, &scoped_props)
        {
            Ok(_) => {}
            Err(DbError::NotAuthorized(_) | DbError::BadData(_) | DbError::NotFound(_)) => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        match self
            .0
            .find_one_updatable_by_id(runbooks, runbook, &select, &scoped_props)
            .await
        {
            Ok(Some(_)) => {}
            Ok(None)
            | Err(DbError::NotAuthorized(_) | DbError::BadData(_) | DbError::NotFound(_)) => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        // Who may start no run in the project may not see what starts one
        // (`assertMayRunTriggersIn`).
        if !holds_any_of(props, &project.to_string(), RUNBOOK_RUN_PERMISSIONS) {
            return Ok(false);
        }
        self.reaches_runbook(
            project,
            runbook,
            &scoped_props,
            &RUNBOOK_RUN_GRANULAR_PERMISSIONS,
        )
        .await
    }

    /// Refuses to move `run` along for somebody whose permission to advance runs does not reach
    /// the private record it is linked to (`assertMayAdvance`).
    pub(crate) async fn check_may_advance(
        &self,
        run: Uuid,
        linked: Linked,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let runs = find_table(RUNS).ok_or_else(no_runs)?;
        for (kind, id) in linked.private() {
            let mut is_reached = false;
            for op in [DatabaseRequestType::Update, DatabaseRequestType::Create] {
                is_reached = is_reached
                    || self
                        .0
                        .private_record_reached(runs, op, id, kind, props)
                        .await?;
            }
            if is_reached {
                continue;
            }
            let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
            let seen = self.0.find_one_by_id(runs, run, Some(&select), props).await;
            return Err(match seen {
                Ok(Some(_)) => DbError::NotAuthorized(format!(
                    "You do not have permission to change this runbook run. {}",
                    private_record_write_reason(kind.noun)
                )),
                Ok(None) | Err(DbError::NotAuthorized(_) | DbError::NotFound(_)) => {
                    DbError::NotFound(RUN_NOT_FOUND_MESSAGE.to_string())
                }
                Err(error) => error,
            });
        }
        Ok(())
    }
}
