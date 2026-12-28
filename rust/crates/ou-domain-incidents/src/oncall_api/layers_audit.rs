//! What a save of a schedule's layers tells the audit log (`ScheduleLayersSave.recordInAuditLog`):
//! each row it wrote, by whoever saved, as each change made on its own is told - a person taken
//! out or a layer deleted with what the row held, a layer or a person moved with their place
//! before and after, a person added. The people of a deleted layer go with it untold, as they do
//! when a layer is deleted on its own.

use crate::schedule_layers_save::ScheduleLayersSavePlan;
use crate::state::{DomainError, IncidentsDomainState};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService, RecordChange};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The rows a save is about to delete, as the audit log will tell them.
pub(super) struct LayersAudit {
    /// The database service, whose audit log is told.
    service: Arc<PgService>,
    layers: &'static PgTableDescriptor,
    layers_deleted: HashMap<Uuid, PgRow>,
    people: &'static PgTableDescriptor,
    people_deleted: HashMap<Uuid, PgRow>,
}

fn ids<'a>(ids: impl Iterator<Item = &'a String>) -> Vec<Uuid> {
    ids.filter_map(|id| Uuid::parse_str(id).ok()).collect()
}

fn people_ids(plan: &ScheduleLayersSavePlan) -> Vec<Uuid> {
    ids(plan.layer_user_deletes.iter().map(|row| &row.id))
}

fn layer_ids(plan: &ScheduleLayersSavePlan) -> Vec<Uuid> {
    ids(plan.layer_deletes.iter().map(|layer| &layer.id))
}

impl LayersAudit {
    /// Reads what `plan` deletes, before it is written: once the rows are gone, nothing could say
    /// who was in the layer. A read that fails is the save's own failure. `None` where the server
    /// writes through no database service.
    pub(super) async fn before(
        state: &IncidentsDomainState,
        props: &InteractionProps,
        plan: &ScheduleLayersSavePlan,
    ) -> Result<Option<Self>, DomainError> {
        let (Some(service), Some(layers), Some(people)) = (
            state.record_service(),
            find_table("OnCallDutyPolicyScheduleLayer"),
            find_table("OnCallDutyPolicyScheduleLayerUser"),
        ) else {
            return Ok(None);
        };
        let layers_deleted = service
            .rows_before_delete(layers, &layer_ids(plan), props)
            .await?;
        let people_deleted = service
            .rows_before_delete(people, &people_ids(plan), props)
            .await?;
        Ok(Some(Self {
            service,
            layers,
            layers_deleted,
            people,
            people_deleted,
        }))
    }

    /// Tells the audit log of `project_id` what `plan` wrote; `people_added` are the rows of the
    /// people it added.
    pub(super) async fn tell(
        self,
        props: &InteractionProps,
        project_id: &str,
        plan: &ScheduleLayersSavePlan,
        people_added: &[String],
    ) {
        let service = &self.service;
        let project = Uuid::parse_str(project_id).ok();
        service
            .record_deletes_in_audit_log(self.people, &people_ids(plan), self.people_deleted, props)
            .await;
        service
            .record_deletes_in_audit_log(self.layers, &layer_ids(plan), self.layers_deleted, props)
            .await;
        let layers = plan
            .layer_order_updates
            .iter()
            .map(|write| (self.layers, &write.layer.id, write.layer.order, write.order));
        let people = plan.layer_user_order_updates.iter().map(|write| {
            let row = &write.layer_user;
            (self.people, &row.id, row.order, write.order)
        });
        for (table, id, was, now) in layers.chain(people) {
            let Ok(id) = Uuid::parse_str(id) else {
                continue;
            };
            let place = |order: i32| Map::from_iter([("order".to_string(), json!(order))]);
            let change = RecordChange::new(id, project, Some(place(was)), place(now));
            service
                .record_update_in_audit_log(table, change, props)
                .await;
        }
        for id in ids(people_added.iter()) {
            service
                .record_create_in_audit_log(self.people, id, project, props)
                .await;
        }
    }
}
