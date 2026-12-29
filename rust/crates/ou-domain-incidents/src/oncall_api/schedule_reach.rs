//! What a caller's own permissions reach of the on-call schedules, their layers and the people in
//! them, and of the policies that page them, asked of the service that reads and writes every
//! record with them: the timeline, the layers and a save of them find the schedules the list of
//! schedules finds, and each change of a save is let through as it is when made on its own.

use super::schedules::{
    ONCALL_POLICY_READ, ONCALL_SCHEDULE_LAYER_READ, ONCALL_SCHEDULE_LAYER_USER_CREATE,
};
use super::timeline::{
    ONCALL_SCHEDULE_LAYER_USER_MODEL, ONCALL_SCHEDULE_MODEL, ONCALL_SCHEDULE_OWNER_TEAM_MODEL,
    ONCALL_USER_OVERRIDE_MODEL,
};
use crate::incidents_api::{pg_service_for_request, TableAccess};
use crate::state::{DomainError, IncidentsDomainState, OnCallScheduleRecord, StoredUserOverride};
use ou_db_pg::table_permission::ModelPermissions;
use ou_db_pg::{
    find_table, relation_id, DatabaseRequestType, DeleteBy, InteractionProps, PgRow, PgService,
    UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The column in which what belongs to a schedule names it.
const SCHEDULE_ID: &str = "onCallDutyPolicyScheduleId";

/// What a list is asked: its query, its select and its limit.
type Asked = (Map<String, Value>, Map<String, Value>, u32);

/// The policies and the schedules that some overrides are for, by their ids in lower case.
#[derive(Default)]
pub(super) struct OverrideScopes {
    pub(super) policies: BTreeSet<String>,
    pub(super) schedules: BTreeSet<String>,
}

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

    /// Leaves in `schedules` those whose layers the list of layers finds for the caller: without
    /// its layers, a schedule would look as if nobody were on call. The layers of a schedule are
    /// read as the schedule is, so the first answers for all.
    pub(super) async fn keep_those_with_layers_read(
        &self,
        schedules: &mut Vec<OnCallScheduleRecord>,
    ) -> Result<(), DomainError> {
        let first_of = |schedule: &OnCallScheduleRecord| {
            let first = schedule.layers.first();
            first.map(|layer| layer.id.to_lowercase())
        };
        let layers = schedules.iter().filter_map(first_of).collect();
        let layers = self.read(&ONCALL_SCHEDULE_LAYER_READ.model, layers).await?;
        schedules.retain(|schedule| first_of(schedule).is_none_or(|layer| layers.contains(&layer)));
        Ok(())
    }

    /// Leaves in each of `schedules` the teams that the list of its owners finds for the caller:
    /// none for one who may read no owners at all.
    pub(super) async fn keep_owner_teams_read(
        &self,
        schedules: &mut [OnCallScheduleRecord],
    ) -> Result<(), DomainError> {
        let owned = schedules
            .iter()
            .filter(|schedule| !schedule.owner_team_ids.is_empty());
        let owned = lower_cased(owned.map(|schedule| &schedule.id));
        if owned.is_empty() {
            return Ok(());
        }
        let query = self.those_that(SCHEDULE_ID, &owned);
        let select = [SCHEDULE_ID, "teamId"].map(|column| (column.to_string(), Value::Bool(true)));
        let asked = (query, Map::from_iter(select), LIMIT_MAX);
        let rows = self.find(&ONCALL_SCHEDULE_OWNER_TEAM_MODEL, asked).await;
        let rows = none_if_refused(rows)?;
        let owners: BTreeSet<(String, String)> = rows
            .iter()
            .filter_map(|row| Some((id_in(row, SCHEDULE_ID)?, id_in(row, "teamId")?)))
            .collect();
        for schedule in schedules {
            let id = schedule.id.to_lowercase();
            schedule
                .owner_team_ids
                .retain(|team| owners.contains(&(id.clone(), team.to_lowercase())));
        }
        Ok(())
    }

    /// Those of `policies` that the list of policies finds for the caller, by their ids in lower
    /// case: none for one who may read no policy at all.
    pub(super) async fn policies_read<'a>(
        &self,
        policies: impl Iterator<Item = &'a String>,
    ) -> Result<BTreeSet<String>, DomainError> {
        if !ONCALL_POLICY_READ.is_held(&self.props, &self.project_id) {
            return Ok(BTreeSet::new());
        }
        self.read(&ONCALL_POLICY_READ.model, lower_cased(policies))
            .await
    }

    /// The policies and the schedules whose own overrides, of `overrides`, the list of overrides
    /// finds for the caller: none for one who may read no policy at all. An override on a policy
    /// is read as the policy is, and one on a schedule as the schedule is, so one of them answers
    /// for all.
    pub(super) async fn scopes_of_overrides_read(
        &self,
        overrides: &[StoredUserOverride],
    ) -> Result<OverrideScopes, DomainError> {
        let mut of_policies = BTreeMap::new();
        let mut of_schedules = BTreeMap::new();
        for item in overrides {
            let id = item.id.to_lowercase();
            if let Some(schedule) = item.record.schedule_id() {
                of_schedules.insert(schedule.to_lowercase(), id);
            } else if let Some(policy) = item.record.policy_id() {
                of_policies.insert(policy.to_lowercase(), id);
            }
        }
        let asked = of_policies.values().chain(of_schedules.values()).cloned();
        let read = self
            .read(&ONCALL_USER_OVERRIDE_MODEL, asked.collect())
            .await;
        let read = none_if_refused(read)?;
        let of_those_read = |mut one_of: BTreeMap<String, String>| {
            one_of.retain(|_, id| read.contains(id));
            one_of.into_keys().collect()
        };
        Ok(OverrideScopes {
            policies: of_those_read(of_policies),
            schedules: of_those_read(of_schedules),
        })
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
        let rows = self.find(model, self.asking_for(&ids)).await?;
        Ok(ids_of(&rows))
    }

    /// What the list of `model`'s records answers the caller who asks it so.
    async fn find(
        &self,
        model: &ModelPermissions,
        (query, select, limit): Asked,
    ) -> Result<Vec<PgRow>, DomainError> {
        let (table, props) = (table_of(model)?, &self.props);
        let found = self
            .service
            .find_by(table, query, Some(&select), None, 0, limit, props, false)
            .await?;
        Ok(found.rows)
    }

    /// What asks a table for `ids`.
    fn asking_for(&self, ids: &BTreeSet<String>) -> Asked {
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        (self.those_that("_id", ids), select, limit)
    }

    /// What finds the project's records that name one of `ids` in `column`.
    fn those_that(&self, column: &str, ids: &BTreeSet<String>) -> Map<String, Value> {
        Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            (
                column.to_string(),
                json!({ "_type": "Includes", "value": ids }),
            ),
        ])
    }
}

fn table_of(model: &ModelPermissions) -> Result<&'static PgTableDescriptor, DomainError> {
    let name = model.table_name;
    find_table(name).ok_or_else(|| DomainError::Internal(format!("There is no table {name}.")))
}

/// What a list found: nothing, for a caller whom it refuses.
fn none_if_refused<T: Default>(found: Result<T, DomainError>) -> Result<T, DomainError> {
    match found {
        Err(DomainError::NotAuthorized(_) | DomainError::PaymentRequired(_)) => Ok(T::default()),
        found => found,
    }
}

fn lower_cased<'a>(ids: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
    ids.map(|id| id.to_lowercase()).collect()
}

fn ids_of(rows: &[PgRow]) -> BTreeSet<String> {
    rows.iter().filter_map(|row| id_in(row, "_id")).collect()
}

/// The id that `row` holds in `column`, in lower case.
fn id_in(row: &PgRow, column: &str) -> Option<String> {
    let id = row.get(column).and_then(relation_id::read)?;
    Some(id.to_lowercase())
}
