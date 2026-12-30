//! What a record is on, for the grouping rules that put records together by it: the services, with
//! those connected to them on the Service Map (Node's `ConnectedServices`), and the other
//! resources (`AffectedResourceGroupingKey`). A record is on what it is linked to itself, and on
//! what its monitors are linked to.

use super::*;
use crate::pg::pg_err;
use crate::rules::RuleSubject;
use ou_ai::insight_scan::connected_services::read_adjacent_service_ids_by_service_id;
use ou_workers::affected_resources::{
    read_for_alert, read_for_incident, read_for_monitors, LinkedAffectedResourceType,
};
use ou_workers::monitor_resources::device_id_for_monitor;
use std::collections::BTreeSet;

/// What a rule reads of a record to group it by the services or the resources it is on. A rule
/// that groups by neither reads nothing.
#[derive(Debug, Default)]
pub(super) struct RecordPlaces {
    /// The services the record is on and every service one call away from them. Empty for a record
    /// on no service.
    pub(super) connected_services: HashSet<Uuid>,
    /// `<Kind>:<id>` of every resource the record is on, but its monitors.
    pub(super) resources: BTreeSet<String>,
}

impl RecordPlaces {
    /// Reads what `rule` groups by. A read that fails is logged and counts as none: the record is
    /// then grouped by its monitor, rather than not at all.
    pub(super) async fn read(
        pool: &PgPool,
        meta: PgEpisodeMeta,
        rule: &PgGroupingRule,
        subject: &RuleSubject,
    ) -> Self {
        let mut places = Self::default();
        if rule.group_by_connected_services {
            match read_connected_services(pool, meta, subject).await {
                Ok(services) => places.connected_services = services,
                Err(error) => tracing::error!(
                    record_id = %subject.record_id,
                    %error,
                    "The services of a record could not be read; it is grouped by its monitor"
                ),
            }
        }
        if rule.group_by_affected_resource {
            places.resources = read_resources(pool, meta.kind, subject).await;
        }
        places
    }
}

/// `ConnectedServices.readForAlert` and `readForIncident`.
async fn read_connected_services(
    pool: &PgPool,
    meta: PgEpisodeMeta,
    subject: &RuleSubject,
) -> Result<HashSet<Uuid>, DomainError> {
    let own = read_services_of_records(pool, meta, subject.project_id, &[subject.record_id])
        .await?
        .remove(&subject.record_id)
        .unwrap_or_default();
    let connected = read_adjacent_service_ids_by_service_id(
        pool,
        subject.project_id,
        own.iter().map(Uuid::to_string),
    )
    .await
    .map_err(pg_err("grouping"))?;
    Ok(connected
        .values()
        .flatten()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .chain(own.iter().copied())
        .collect())
}

/// The monitors of the record `r` in SQL: an alert has one at most, an incident any number.
const fn monitors_of_the_record(kind: EpisodeKind) -> &'static str {
    match kind {
        EpisodeKind::Incident => {
            r#"SELECT im."monitorId" FROM "IncidentMonitor" im WHERE im."incidentId" = r."_id""#
        }
        EpisodeKind::Alert => r#"r."monitorId""#,
    }
}

/// The services each of the records is on, its own and its monitors' (`readServicesOfAlerts`,
/// `readServicesOfIncidents`). A record on none is left out.
pub(super) async fn read_services_of_records(
    executor: impl sqlx::PgExecutor<'_>,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    record_ids: &[Uuid],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, DomainError> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT DISTINCT r."_id", s."_id"
           FROM "{record}" r
           CROSS JOIN LATERAL (
               SELECT rs."serviceId" FROM "{record}Service" rs WHERE rs."{record_id}" = r."_id"
               UNION ALL
               SELECT ms."serviceId"
               FROM "MonitorService" ms
               JOIN "Monitor" m ON m."_id" = ms."monitorId"
                   AND m."projectId" = $1 AND m."deletedAt" IS NULL
               WHERE ms."monitorId" IN ({monitors})
           ) linked
           JOIN "Service" s ON s."_id" = linked."serviceId"
               AND s."projectId" = $1 AND s."deletedAt" IS NULL
           WHERE r."projectId" = $1 AND r."_id" = ANY($2) AND r."deletedAt" IS NULL"#,
        record = meta.rec_table,
        record_id = meta.rec_col,
        monitors = monitors_of_the_record(meta.kind),
    )))
    .bind(project_id)
    .bind(record_ids)
    .fetch_all(executor)
    .await
    .map_err(pg_err("grouping"))?;
    let mut services: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (record_id, service_id) in rows {
        services.entry(record_id).or_default().insert(service_id);
    }
    Ok(services)
}

/// SQL that is true of an `episode` with a record on one of the services of the parameter
/// `services`, by a link of its own or of one of its monitors
/// (`ConnectedServices.pickConnectedEpisodeId`). `$1` is the project.
pub(super) fn holds_a_record_on(meta: PgEpisodeMeta, services: &str) -> String {
    format!(
        r#"EXISTS (
               SELECT 1
               FROM "{member_table}" member
               JOIN "{record}" r ON r."_id" = member."{record_id}"
                   AND r."projectId" = $1 AND r."deletedAt" IS NULL
               WHERE member."{episode_id}" = episode."_id"
                 AND member."projectId" = $1 AND member."deletedAt" IS NULL
                 AND (
                     EXISTS (
                         SELECT 1
                         FROM "{record}Service" rs
                         JOIN "Service" s ON s."_id" = rs."serviceId"
                             AND s."projectId" = $1 AND s."deletedAt" IS NULL
                         WHERE rs."{record_id}" = r."_id" AND rs."serviceId" = ANY({services}))
                     OR EXISTS (
                         SELECT 1
                         FROM "MonitorService" ms
                         JOIN "Monitor" m ON m."_id" = ms."monitorId"
                             AND m."projectId" = $1 AND m."deletedAt" IS NULL
                         JOIN "Service" s ON s."_id" = ms."serviceId"
                             AND s."projectId" = $1 AND s."deletedAt" IS NULL
                         WHERE ms."monitorId" IN ({monitors})
                           AND ms."serviceId" = ANY({services}))))"#,
        member_table = meta.member_table,
        record = meta.rec_table,
        record_id = meta.rec_col,
        episode_id = meta.ep_col,
        monitors = monitors_of_the_record(meta.kind),
    )
}

/// What stands for `resources` in a grouping key (`AffectedResourceGroupingKey.getGroupingKeyPart`):
/// for a record on none its monitor, unless the rule groups by that already.
pub(crate) fn resources_key_part(
    resources: &BTreeSet<String>,
    monitor: Option<Uuid>,
    groups_by_monitor: bool,
) -> String {
    if !resources.is_empty() {
        let resources: Vec<&str> = resources.iter().map(String::as_str).collect();
        return format!("resources:{}", resources.join(","));
    }
    match monitor {
        Some(monitor) if !groups_by_monitor => format!("monitor:{monitor}"),
        _ => "resources:none".to_string(),
    }
}

/// `<Kind>:<id>` of every resource a record is on, but its monitors
/// (`AffectedResourceGroupingKey.readKeysForAlert`, `readKeysForIncident`). A read that fails is
/// logged and counts as none: the record is then grouped by its monitor, rather than not at all.
pub(crate) async fn read_resources(
    pool: &PgPool,
    kind: EpisodeKind,
    subject: &RuleSubject,
) -> BTreeSet<String> {
    match read_linked_resources(pool, kind, subject).await {
        Ok(resources) => resources,
        Err(error) => {
            tracing::error!(
                record_id = %subject.record_id,
                %error,
                "The resources of a record could not be read; it is grouped by its monitor"
            );
            BTreeSet::new()
        }
    }
}

/// The resources of every kind but monitors, and the network devices the monitors watch.
async fn read_linked_resources(
    pool: &PgPool,
    kind: EpisodeKind,
    subject: &RuleSubject,
) -> Result<BTreeSet<String>, sqlx::Error> {
    let project_id = subject.project_id;
    let monitor_ids: Vec<Uuid> = subject.monitors.iter().map(|monitor| monitor.id).collect();
    let mut linked = match kind {
        EpisodeKind::Incident => read_for_incident(pool, project_id, subject.record_id).await?,
        EpisodeKind::Alert => read_for_alert(pool, project_id, subject.record_id).await?,
    };
    linked.extend(read_for_monitors(pool, project_id, &monitor_ids).await?);
    let mut resources: BTreeSet<String> = linked
        .iter()
        .filter(|resource| resource.resource_type != LinkedAffectedResourceType::Monitor)
        .map(|resource| format!("{}:{}", resource.resource_type.as_str(), resource.id))
        .collect();
    let rows = sqlx::query(
        r#"SELECT "networkDeviceId"::text AS "linked",
                  "autoProvisionedNetworkDeviceId"::text AS "madeFor", "monitorSteps"
           FROM "Monitor"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&monitor_ids)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let steps: Option<Value> = row.try_get("monitorSteps")?;
        let devices = [
            row.try_get("linked")?,
            row.try_get("madeFor")?,
            Some(device_id_for_monitor(steps.as_ref(), "")),
        ];
        for device in devices.into_iter().flatten() {
            let device: String = device;
            let device = device.trim().to_lowercase();
            if !device.is_empty() {
                resources.insert(format!(
                    "{}:{device}",
                    LinkedAffectedResourceType::NetworkDevice.as_str()
                ));
            }
        }
    }
    Ok(resources)
}
