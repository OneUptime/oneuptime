//! Which of the monitors linked to a template do otherwise than it says now (#16490).
//!
//! A monitor holds a copy of its template's criteria, and an edit of the template changes no
//! monitor before it is synced. Nothing said so: a template that was given an incident went on
//! next to thousands of monitors that opened none.

use super::super::*;
use super::monitor_routes::{require_project_template, require_template_target_monitor};
use super::template_sync::lookup_auto_provisioned_device_id;
use crate::monitor_lifecycle::{template_differences, TemplateDifferences};
use futures::TryStreamExt;
use sqlx::Row as _;

/// How many of the monitors that differ are named, for the person who is about to sync them.
const NAMED_MONITORS: usize = 5;

/// The linked monitors that differ in one thing.
#[derive(Debug, Default)]
struct Differing {
    count: u64,
    /// The first of them by name.
    monitors: Vec<Value>,
}

impl Differing {
    fn add(&mut self, monitor: &MonitorRecord) {
        self.count += 1;
        if self.monitors.len() < NAMED_MONITORS {
            let named = json!({ "id": monitor.id, "name": monitor.name });
            self.monitors.push(named);
        }
    }

    fn as_json(&self) -> Value {
        json!({ "count": self.count, "monitors": self.monitors })
    }
}

/// What the monitors linked to a template were found to be.
#[derive(Debug, Default)]
struct Compared {
    linked: u64,
    criteria: Differing,
    interval: Differing,
}

impl Compared {
    fn add(&mut self, monitor: &MonitorRecord, differences: TemplateDifferences) {
        self.linked += 1;
        if differences.criteria {
            self.criteria.add(monitor);
        }
        if differences.interval {
            self.interval.add(monitor);
        }
    }
}

fn unreadable(error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("comparing monitors with their template: {error}"))
}

/// Compares the linked monitors that `reachable` holds, by name. They are read one after the
/// other: a template may have tens of thousands, each with its own copy of the criteria.
async fn compare_linked_monitors(
    pool: &PgPool,
    template: &MonitorTemplateRecord,
    reachable: &ReachableIds,
) -> Result<Compared, DomainError> {
    let mut compared = Compared::default();
    let ids = (
        Uuid::parse_str(&template.id),
        Uuid::parse_str(&template.project_id),
    );
    let (Ok(template_id), Ok(project_id)) = ids else {
        return Ok(compared);
    };
    let mut rows = sqlx::query(
        r#"SELECT "_id", "name", "monitorType", "monitorSteps", "monitoringInterval",
                  "minimumProbeAgreement", "autoProvisionedNetworkDeviceId"
           FROM "Monitor"
           WHERE "monitorTemplateId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "name", "_id""#,
    )
    .bind(template_id)
    .bind(project_id)
    .fetch(pool);
    while let Some(row) = rows.try_next().await.map_err(unreadable)? {
        let id: Uuid = row.try_get("_id").map_err(unreadable)?;
        let id = id.to_string();
        if matches!(reachable, ReachableIds::Set(ids) if !ids.contains(&id)) {
            continue;
        }
        let name: Option<String> = row.try_get("name").map_err(unreadable)?;
        let monitor_type: Option<String> = row.try_get("monitorType").map_err(unreadable)?;
        let monitor = MonitorRecord {
            id,
            name: name.unwrap_or_default(),
            monitor_type: monitor_type.unwrap_or_default(),
            monitor_steps: row.try_get("monitorSteps").map_err(unreadable)?,
            monitoring_interval: row.try_get("monitoringInterval").map_err(unreadable)?,
            minimum_probe_agreement: row.try_get("minimumProbeAgreement").map_err(unreadable)?,
            ..MonitorRecord::default()
        };
        let device: Option<Uuid> = row
            .try_get("autoProvisionedNetworkDeviceId")
            .map_err(unreadable)?;
        let device = device.map(|id| id.to_string());
        let differences = template_differences(template, &monitor, device.as_deref());
        compared.add(&monitor, differences);
    }
    Ok(compared)
}

/// `GET /monitor-template/{monitorTemplateId}/differences`: how many of the linked monitors that
/// the caller may read differ from the template in their criteria and in how often they are
/// checked, with the names of the first of each.
pub(in super::super) async fn template_differences_of_linked(
    State(state): State<Arc<CoreDomainState>>,
    Path(template_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let template = require_project_template(&state, &props, &project_id, &tid).await?;
    let read = DatabaseRequestType::Read;
    check_model_permissions(&MONITOR, &props, read)?;
    let linked = &template.linked_monitor_ids;
    let reachable =
        reachable_record_ids(&state, &props, &project_id, "Monitor", read, Some(linked)).await?;
    let compared = if let Some(pool) = state.store.pg_pool() {
        compare_linked_monitors(pool, &template, &reachable).await?
    } else {
        let mut compared = Compared::default();
        for id in linked {
            let Some(monitor) = state.store.get_monitor(id).await? else {
                continue;
            };
            if reachable.allows_monitor(&monitor, &props, read) {
                let device = lookup_auto_provisioned_device_id(&state, &monitor).await?;
                let differences = template_differences(&template, &monitor, device.as_deref());
                compared.add(&monitor, differences);
            }
        }
        compared
    };
    Ok(Json(json!({
        "linkedMonitors": compared.linked,
        "criteria": compared.criteria.as_json(),
        "interval": compared.interval.as_json(),
    })))
}

/// `GET /monitor-template/{monitorTemplateId}/differences/{monitorId}`: whether one linked
/// monitor differs from the template in its criteria, and in how often it is checked.
pub(in super::super) async fn template_differences_of_one(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let template = require_project_template(&state, &props, &project_id, &tid).await?;
    let read = DatabaseRequestType::Read;
    let monitor = require_template_target_monitor(&state, &props, read, &project_id, &mid).await?;
    let linked_to = monitor.monitor_template_id.as_deref();
    if !linked_to.is_some_and(|linked| linked.eq_ignore_ascii_case(&tid)) {
        return Err(DomainError::BadData(MONITOR_NOT_LINKED_MESSAGE.to_string()));
    }
    let device = lookup_auto_provisioned_device_id(&state, &monitor).await?;
    let differences = template_differences(&template, &monitor, device.as_deref());
    Ok(Json(json!(differences)))
}
