//! What keeps a monitor quiet as a whole: that everything it watches is under maintenance. This
//! is asked of each of its metric queries, and not of what they name together: what is wrong may
//! be the one thing that nobody works on.

use super::{MaintainedResourceKeys, MonitorMaintenanceSuppressionResult};
use ou_workers::monitor_resources::{
    resolve_refs, steps_on_current_values, watched_parts, NameMatch, ResolvedResources,
    ResourceKind,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Metric filter attribute for Data Observability data stores (`DataObservabilityAttribute.DataStoreId`).
const DATA_STORE_ID_ATTR: &str = "oneuptime.data.store.id";

/// Metric filter attribute for Data Observability checks (`DataCheckAttribute.CheckId`).
const DATA_CHECK_ID_ATTR: &str = "oneuptime.data.check.id";

/// Whether a monitor names a database, as a server or as a data store, or a cloud resource. Only
/// the maintenance of these keeps a monitor quiet as a whole; that of a host, say, does so for the
/// series of the host.
pub(super) fn names_a_database_or_cloud_resource(
    monitor_type: &str,
    monitor_steps: &Value,
) -> bool {
    let parts = watched_parts(monitor_type, Some(monitor_steps));
    parts.iter().any(|part| {
        names_a_data_store(&part.filters)
            || !part.refs.database_endpoints().is_empty()
            || !part.refs.ids(ResourceKind::DatabaseServer).is_empty()
            || !part.refs.ids(ResourceKind::CloudResource).is_empty()
    })
}

/// What keeps the monitor quiet: the databases and cloud resources that it names, when all that it
/// watches is under maintenance. Nothing when one of its queries, or a step that has none, names
/// something that is not, or nothing that this project has.
///
/// # Errors
///
/// When it cannot be read what the monitor names: people would be told in the middle of the
/// maintenance. The next check asks again.
pub(super) async fn kept_quiet_by(
    pool: &PgPool,
    project_id: Uuid,
    (monitor_type, monitor_steps): (&str, &Value),
    maintained: &MaintainedResourceKeys,
) -> Result<MonitorMaintenanceSuppressionResult, sqlx::Error> {
    let steps = Some(monitor_steps);
    let current = steps_on_current_values(pool, project_id, monitor_type, steps).await;
    let mut data_stores: BTreeSet<Uuid> = BTreeSet::new();
    let mut resources = ResolvedResources::default();
    for part in watched_parts(monitor_type, current.as_ref().or(steps)) {
        let names_data = names_a_data_store(&part.filters);
        if names_data {
            let store = data_store_of(pool, project_id, &part.filters).await?;
            let Some(store) = store.filter(|id| maintained.data_store_ids.contains(id)) else {
                return Ok(MonitorMaintenanceSuppressionResult::default());
            };
            data_stores.insert(store);
        }
        let named = resolve_refs(pool, project_id, &part.refs, NameMatch::CaseInsensitive).await?;
        if (named.is_empty() && !names_data) || !maintained.holds_all(&named) {
            return Ok(MonitorMaintenanceSuppressionResult::default());
        }
        resources.merge_all(&named);
    }
    Ok(MonitorMaintenanceSuppressionResult {
        suppressing_database_server_ids: resources.ids(ResourceKind::DatabaseServer).to_vec(),
        suppressing_cloud_resource_ids: resources.ids(ResourceKind::CloudResource).to_vec(),
        suppressing_data_store_ids: data_stores.iter().map(Uuid::to_string).collect(),
        ..MonitorMaintenanceSuppressionResult::default()
    })
}

fn names_a_data_store(filters: &Map<String, Value>) -> bool {
    filters.contains_key(DATA_STORE_ID_ATTR) || filters.contains_key(DATA_CHECK_ID_ATTR)
}

/// The data store that a query is filtered by, or that the check it is filtered by looks at. None
/// when this project has no such check.
async fn data_store_of(
    pool: &PgPool,
    project_id: Uuid,
    filters: &Map<String, Value>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let id_at = |attribute| {
        let id = filters.get(attribute).and_then(Value::as_str)?;
        Uuid::parse_str(id.trim()).ok()
    };
    if filters.contains_key(DATA_STORE_ID_ATTR) {
        return Ok(id_at(DATA_STORE_ID_ATTR));
    }
    let Some(check) = id_at(DATA_CHECK_ID_ATTR) else {
        return Ok(None);
    };
    let store: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "dataStoreId" FROM "DataCheck"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(check)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(store.flatten())
}
