//! What the parents of a monitor on an OpenStack cloud speak for
//! (`OpenStackDependencySuppression.ts`).
//!
//! A monitor opens nothing while one it depends on is down. One on a cloud reads all of the
//! cloud's regions, and each region has a RabbitMQ of its own: one that is gone from a region says
//! nothing of a worker in another. The open incidents of the parents say what they are about, and
//! only that waits for them. A parent that is back has not finished speaking either: the agent
//! reads the state of a worker every two minutes and Keystone's every five, so what stood on the
//! parent reads as down a little longer.

use super::*;
use ou_model_hooks::service_references::monitor_depends_on_sql;

/// How long what stood on a parent can still read as down after the parent is back
/// (`OPENSTACK_DEPENDENCY_SETTLE_MINUTES`).
const MINUTES_TO_SETTLE: i64 = 10;

/// The cloud that a log is from.
const CLOUD_OF_A_LOG: &str = "resource.openstack.cloud.name";

const REGION: &str = "openstack.region.name";
/// The machine an exporter reads.
const MACHINE: &str = "openstack_exporter_host";
/// What a series on the state of a worker or an agent is about.
const SERVICE: &str = "service";

/// The agents that live on a machine's own switch (`OPENSTACK_AGENTS_ON_A_MACHINES_SWITCH`).
const ON_A_MACHINES_SWITCH: [&str; 3] = [
    "ovn-controller",
    "neutron-ovn-agent",
    "neutron-openvswitch-agent",
];

/// The series of a grouped monitor that the parents which are down speak for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SeriesOfParents {
    /// The regions in which something is gone for everybody.
    regions: HashSet<String>,
    /// The regions in which something is gone from one machine.
    regions_of_one_machine: HashSet<String>,
}

impl SeriesOfParents {
    /// Whether a series with these labels waits for the parents (`coversRegions`). An exporter
    /// names a machine by its address and Neutron by its host name, so what is gone from one
    /// machine speaks for the agents on the switch of any machine of the region.
    pub(crate) fn include(&self, labels: &Map<String, Value>) -> bool {
        let label = |name: &str| labels.get(name).and_then(Value::as_str).unwrap_or_default();
        let (region, service) = (label(REGION), label(SERVICE));
        if region.is_empty() || self.regions.contains(region) {
            return true;
        }
        // Nova disables a worker itself when its libvirt is gone. A person writes another reason.
        let has_disabled_itself =
            service == "nova-compute" && label("disabledReason").starts_with("AUTO: ");
        self.regions_of_one_machine.contains(region)
            && (has_disabled_itself || ON_A_MACHINES_SWITCH.contains(&service))
    }

    fn add(&mut self, more: Self) {
        self.regions.extend(more.regions);
        self.regions_of_one_machine
            .extend(more.regions_of_one_machine);
    }
}

/// Whether the monitor is one on a cloud (`isOpenStackCloudMonitor`).
fn is_on_a_cloud(type_of_monitor: &str, steps: &Value) -> bool {
    match type_of_monitor {
        monitor_type::OPENSTACK => true,
        monitor_type::LOGS => items(steps.pointer("/value/monitorStepsInstanceArray"))
            .iter()
            .filter_map(|step| step.pointer("/value/logMonitor/attributes"))
            .any(|attributes| truthy(attributes.get(CLOUD_OF_A_LOG))),
        _ => false,
    }
}

impl MonitorRecords {
    /// The parents that keep a monitor from opening records `now`, and which of its series they
    /// speak for. What cannot be read of a cloud changes nothing of what is known.
    pub(crate) async fn parents_in_the_way(
        &self,
        monitor_id: Uuid,
        project_id: Uuid,
        monitor: &MonitorIdentity,
        steps: &Value,
        now: DateTime<Utc>,
    ) -> Result<DependencySuppression, RecordsError> {
        let suppression = self.dependency_suppression(monitor_id).await?;
        if !is_on_a_cloud(&monitor.monitor_type, steps) {
            return Ok(suppression);
        }
        let down = &suppression.suppressing_parents;
        let speaking = self.parents_speaking((monitor_id, project_id), down, now);
        Ok(speaking.await.unwrap_or_else(|error| {
            tracing::warn!(
                "{monitor_id} - Could not read what a monitor's parents speak for: {error}"
            );
            suppression
        }))
    }

    /// The parents that are `down` and those that are just back, and what they speak for. Where
    /// one is down, a region that is over it has its minutes to settle all the same.
    async fn parents_speaking(
        &self,
        (monitor_id, project_id): (Uuid, Uuid),
        down: &[SuppressingParent],
        now: DateTime<Utc>,
    ) -> Result<DependencySuppression, RecordsError> {
        let since = now - ChronoDuration::minutes(MINUTES_TO_SETTLE);
        let mut just_back = self.parents_just_back(monitor_id, since).await?;
        let mut only_series = None;
        if !down.is_empty() {
            just_back.retain(|parent| down.iter().all(|down| down.monitor_id != parent.monitor_id));
            only_series = self.series_of_parents(project_id, down, since).await?;
        }
        if let Some(series) = &mut only_series {
            let settling = self.series_of_parents(project_id, &just_back, since);
            series.add(settling.await?.unwrap_or_default());
        }
        Ok(DependencySuppression {
            suppressing_parents: [down, &just_back].concat(),
            only_series,
        })
    }

    /// The series that the parents' incidents are about, those open and those resolved `since`
    /// then; none when they are about all of them, or none is there to say (`narrowToRegions`).
    async fn series_of_parents(
        &self,
        project_id: Uuid,
        parents: &[SuppressingParent],
        since: DateTime<Utc>,
    ) -> Result<Option<SeriesOfParents>, RecordsError> {
        let states = self
            .project_states(RecordKind::Incident, project_id)
            .await?;
        let unresolved: Vec<Uuid> = states
            .unresolved
            .iter()
            .filter_map(|state| state.parse().ok())
            .collect();
        let parents: Vec<Uuid> = parents.iter().map(|parent| parent.monitor_id).collect();
        let places: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT DISTINCT incident."seriesLabels" ->> $3::text,
                               incident."seriesLabels" ->> $4::text
               FROM "Incident" incident
               INNER JOIN "IncidentMonitor" about ON about."incidentId" = incident."_id"
               WHERE about."monitorId" = ANY($1)
                 AND incident."deletedAt" IS NULL
                 AND (incident."currentIncidentStateId" = ANY($2) OR incident."_id" IN (
                     SELECT was."incidentId" FROM "IncidentStateTimeline" was
                     WHERE was."projectId" = $5 AND was."incidentStateId" = ANY($2)
                       AND was."endsAt" >= $6 AND was."deletedAt" IS NULL
                 ))"#,
        )
        .bind(parents)
        .bind(unresolved)
        .bind(REGION)
        .bind(MACHINE)
        .bind(project_id)
        .bind(since)
        .fetch_all(&self.pool)
        .await?;
        let mut series = SeriesOfParents::default();
        for (region, machine) in &places {
            let Some(region) = region.as_ref().filter(|region| !region.is_empty()) else {
                return Ok(None);
            };
            let is_of_one_machine = machine.as_ref().is_some_and(|name| !name.is_empty());
            let regions = if is_of_one_machine {
                &mut series.regions_of_one_machine
            } else {
                &mut series.regions
            };
            regions.insert(region.clone());
        }
        Ok((!places.is_empty()).then_some(series))
    }

    /// The parents that were offline until some time `since` then (`holdWhileSettling`), but for
    /// those in a circle with the monitor.
    async fn parents_just_back(
        &self,
        monitor_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<Vec<SuppressingParent>, RecordsError> {
        let depends_on_it = monitor_depends_on_sql(r#"parent."_id""#, "$1");
        let parents = format!(
            r#"SELECT DISTINCT ON (parent."_id") parent."_id", parent."name", status."name"
               FROM "MonitorDependency" link
               INNER JOIN "Monitor" parent ON parent."_id" = link."dependsOnMonitorId"
               INNER JOIN "MonitorStatusTimeline" was ON was."monitorId" = parent."_id"
               INNER JOIN "MonitorStatus" status ON status."_id" = was."monitorStatusId"
               WHERE link."monitorId" = $1
                 AND parent."_id" <> $1
                 AND parent."deletedAt" IS NULL
                 AND was."endsAt" >= $2
                 AND was."deletedAt" IS NULL
                 AND status."isOfflineState"
                 AND status."deletedAt" IS NULL
                 AND NOT {depends_on_it}
               ORDER BY parent."_id", was."endsAt" DESC"#
        );
        let parents: Vec<(Uuid, Option<String>, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(parents))
                .bind(monitor_id)
                .bind(since)
                .fetch_all(&self.pool)
                .await?;
        let or = |name: Option<String>, otherwise: &str| {
            name.filter(|name| !name.is_empty())
                .unwrap_or_else(|| otherwise.to_string())
        };
        let parents = parents.into_iter().map(|(id, name, status)| {
            let status = or(status, "Offline");
            SuppressingParent {
                monitor_id: id,
                monitor_name: or(name, "Unnamed monitor"),
                status_name: format!("{status} until moments ago"),
            }
        });
        Ok(parents.collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(region: &str, service: &str, disabled_reason: &str) -> Map<String, Value> {
        let labels = json!({
            REGION: region,
            SERVICE: service,
            "disabledReason": disabled_reason,
            "hostname": "compute-1",
        });
        labels.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_monitor_is_on_a_cloud_by_its_type_or_by_the_logs_it_reads() {
        let reading = |attributes: Value| {
            let step = json!({ "value": { "logMonitor": { "attributes": attributes } } });
            json!({ "value": { "monitorStepsInstanceArray": [step] } })
        };
        let of_a_cloud = reading(json!({ CLOUD_OF_A_LOG: "production" }));
        assert!(is_on_a_cloud(monitor_type::OPENSTACK, &json!({})));
        assert!(is_on_a_cloud(monitor_type::LOGS, &of_a_cloud));
        assert!(!is_on_a_cloud(monitor_type::LOGS, &reading(json!({}))));
        assert!(!is_on_a_cloud(monitor_type::METRICS, &of_a_cloud));
    }

    /// The tables of Node's own test (`OpenStackDependencySuppression.test.ts`).
    #[test]
    fn a_parent_speaks_for_what_its_incidents_are_about() {
        let regions = |names: &[&str]| names.iter().map(ToString::to_string).collect();
        let one_region = SeriesOfParents {
            regions: regions(&["RegionOne"]),
            ..SeriesOfParents::default()
        };
        assert!(one_region.include(&labels("RegionOne", "nova-compute", "")));
        assert!(!one_region.include(&labels("RegionTwo", "nova-compute", "")));
        // A series without a region is one of the whole cloud.
        assert!(one_region.include(&Map::new()));

        let one_machine = SeriesOfParents {
            regions_of_one_machine: regions(&["RegionOne"]),
            ..SeriesOfParents::default()
        };
        let of_libvirt = "AUTO: Connection to libvirt lost: 1";
        for (service, region, disabled_reason, waits) in [
            ("ovn-controller", "RegionOne", "", true),
            ("neutron-ovn-agent", "RegionOne", "", true),
            ("neutron-openvswitch-agent", "RegionOne", "", true),
            ("neutron-dhcp-agent", "RegionOne", "", false),
            ("neutron-l3-agent", "RegionOne", "", false),
            ("ovn-controller", "RegionTwo", "", false),
            ("nova-compute", "RegionOne", of_libvirt, true),
            ("nova-compute", "RegionOne", "", false),
            ("nova-compute", "RegionOne", "swapping a disk", false),
            ("nova-compute", "RegionOne", "see AUTO: above", false),
            ("nova-compute", "RegionTwo", of_libvirt, false),
            ("cinder-volume", "RegionOne", "AUTO: anything", false),
        ] {
            let of_series = labels(region, service, disabled_reason);
            let case = format!("{service} in {region}, {disabled_reason:?}");
            assert_eq!(one_machine.include(&of_series), waits, "{case}");
        }

        let both = SeriesOfParents {
            regions: regions(&["RegionOne"]),
            regions_of_one_machine: regions(&["RegionOne"]),
        };
        assert!(both.include(&labels("RegionOne", "neutron-dhcp-agent", "")));
    }
}
