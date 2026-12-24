//! What a caller's own permissions reach of the on-call schedules, their layers and the people in
//! them, asked of the service that reads and writes every record with them: the timeline, the
//! layers and a save of them find the schedules the list of schedules finds, and each change of a
//! save is let through as it is when made on its own.

use super::schedules::{
    ONCALL_POLICY_READ, ONCALL_SCHEDULE_LAYER_READ, ONCALL_SCHEDULE_LAYER_USER_CREATE,
};
use super::timeline::{ONCALL_SCHEDULE_LAYER_USER_MODEL, ONCALL_SCHEDULE_MODEL};
use crate::incidents_api::{pg_service_for_request, TableAccess};
use crate::state::{DomainError, IncidentsDomainState, OnCallScheduleRecord, PagingPolicy};
use ou_db_pg::table_permission::ModelPermissions;
use ou_db_pg::{
    find_table, relation_id, DatabaseRequestType, DeleteBy, InteractionProps, PgRow, PgService,
    UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

/// What one caller reaches in one project.
pub(super) struct CallerReach {
    service: Arc<PgService>,
    props: InteractionProps,
    project_id: String,
}

impl CallerReach {
    /// The reach of `props` in `project_id`, and those of `schedules`, which are the project's,
    /// that the list of schedules finds for them.
    pub(super) async fn of(
        state: &IncidentsDomainState,
        props: &InteractionProps,
        project_id: &str,
        mut schedules: Vec<OnCallScheduleRecord>,
    ) -> Result<(Self, Vec<OnCallScheduleRecord>), DomainError> {
        #[cfg(feature = "testing")]
        let in_memory =
            crate::testing::schedules::service_over_schedules(state, project_id, &schedules)
                .await?;
        #[cfg(not(feature = "testing"))]
        let in_memory = None;
        let service = in_memory
            .or_else(|| pg_service_for_request(state))
            .ok_or_else(|| {
                DomainError::Internal("There is no database to read on-call schedules from.".into())
            })?;
        let mut props = props.clone();
        props.tenant_id = Some(project_id.to_string());
        props.is_multi_tenant_request = false;
        let reach = Self {
            service,
            props,
            project_id: project_id.to_string(),
        };
        let ids = lower_cased(schedules.iter().map(|schedule| &schedule.id));
        let found = reach.read(&ONCALL_SCHEDULE_MODEL, ids).await?;
        schedules.retain(|schedule| found.contains(&schedule.id.to_lowercase()));
        Ok((reach, schedules))
    }

    /// Leaves in `schedule` the layers and the people that the lists of them find for the caller.
    pub(super) async fn keep_layers_read(
        &self,
        schedule: &mut OnCallScheduleRecord,
    ) -> Result<(), DomainError> {
        let layers = lower_cased(schedule.layers.iter().map(|layer| &layer.id));
        let people = schedule.layers.iter().flat_map(|layer| &layer.layer_users);
        let people = lower_cased(people.map(|person| &person.id));
        let layers = self.read(&ONCALL_SCHEDULE_LAYER_READ.model, layers).await?;
        let people = self.read(&ONCALL_SCHEDULE_LAYER_USER_MODEL, people).await?;
        schedule
            .layers
            .retain(|layer| layers.contains(&layer.id.to_lowercase()));
        for layer in &mut schedule.layers {
            layer
                .layer_users
                .retain(|person| people.contains(&person.id.to_lowercase()));
        }
        Ok(())
    }

    /// Those of `policies` that the list of policies finds for the caller, by their ids in lower
    /// case: none for one who may read no policy at all.
    pub(super) async fn policies_read<'a>(
        &self,
        policies: impl Iterator<Item = &'a PagingPolicy>,
    ) -> Result<BTreeSet<String>, DomainError> {
        if !ONCALL_POLICY_READ.is_held(&self.props, &self.project_id) {
            return Ok(BTreeSet::new());
        }
        let ids = lower_cased(policies.map(|policy| &policy.id));
        self.read(&ONCALL_POLICY_READ.model, ids).await
    }

    /// Refuses a save whose caller may not make the change `access` is about to every one of
    /// `ids`: in the words of its table when they hold no permission for it at all, with `refusal`
    /// when theirs does not reach one of them.
    pub(super) async fn assert_changes<'a>(
        &self,
        access: &TableAccess,
        ids: impl Iterator<Item = &'a String>,
        refusal: &str,
    ) -> Result<(), DomainError> {
        access.assert_held(&self.props, &self.project_id, access.op.verb())?;
        let table = table_of(&access.model)?;
        let ids = lower_cased(ids);
        let (query, select, limit) = self.asking_for(&ids);
        let reached = if access.op == DatabaseRequestType::Delete {
            let mut delete = DeleteBy::new(query, self.props.clone());
            delete.limit = limit;
            self.service
                .find_rows_and_hold_delete_to_them(table, &mut delete, &select)
                .await?
        } else {
            let order = Map::from_iter([("order".to_string(), json!(1))]);
            let mut update = UpdateBy::new(query, order, self.props.clone());
            update.limit = limit;
            self.service
                .find_rows_and_hold_update_to_them(table, &mut update, &select)
                .await?
        };
        if ids.is_subset(&ids_of(&reached)) {
            return Ok(());
        }
        Err(DomainError::NotAuthorized(refusal.to_string()))
    }

    /// Refuses a save whose caller may not add people to the layers of `schedule_id`, in the words
    /// an addition made on its own is refused in.
    pub(super) async fn assert_adds_people(&self, schedule_id: &str) -> Result<(), DomainError> {
        let create = &ONCALL_SCHEDULE_LAYER_USER_CREATE;
        create.assert_held(&self.props, &self.project_id, create.op.verb())?;
        let row = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            ("onCallDutyPolicyScheduleId".to_string(), json!(schedule_id)),
        ]);
        self.service
            .check_create_scope_of(table_of(&create.model)?, &row, &self.props, None)
            .await?;
        Ok(())
    }

    /// Those of `ids` that the list of `model`'s records finds for the caller.
    async fn read(
        &self,
        model: &ModelPermissions,
        ids: BTreeSet<String>,
    ) -> Result<BTreeSet<String>, DomainError> {
        if ids.is_empty() {
            return Ok(ids);
        }
        let (query, select, limit) = self.asking_for(&ids);
        let found = self
            .service
            .find_by(
                table_of(model)?,
                query,
                Some(&select),
                None,
                0,
                limit,
                &self.props,
                false,
            )
            .await?;
        Ok(ids_of(&found.rows))
    }

    /// What asks a table for `ids`: the query, the select and the limit.
    fn asking_for(&self, ids: &BTreeSet<String>) -> (Map<String, Value>, Map<String, Value>, u32) {
        let ids_named = json!({ "_type": "Includes", "value": ids });
        let query = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            ("_id".to_string(), ids_named),
        ]);
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        (query, select, u32::try_from(ids.len()).unwrap_or(u32::MAX))
    }
}

fn table_of(model: &ModelPermissions) -> Result<&'static PgTableDescriptor, DomainError> {
    let name = model.table_name;
    find_table(name).ok_or_else(|| DomainError::Internal(format!("There is no table {name}.")))
}

fn lower_cased<'a>(ids: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
    ids.map(|id| id.to_lowercase()).collect()
}

fn ids_of(rows: &[PgRow]) -> BTreeSet<String> {
    rows.iter()
        .filter_map(|row| row.get("_id").and_then(relation_id::read))
        .map(|id| id.to_lowercase())
        .collect()
}
