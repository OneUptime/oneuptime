//! The machines of an OpenStack cloud that had what a monitor looks for (`OpenStackMachinesSeen.ts`).
//!
//! A machine with nothing but OVN's databases reads exactly like one whose Open vSwitch stopped.
//! The cloud's inventory tells them apart: it keeps, for each machine, when each part of the
//! network was last seen there. So a monitor that alerts on a part that goes away names that fact
//! (`onlyWhereSeen`), and only the machines that have had the part are judged.

use super::TelemetryMonitorEvaluator;
use crate::metric_formula::SeriesAttributes;
use std::collections::HashSet;
use uuid::Uuid;

/// The labels that say which machine of a cloud a series is of.
const REGION: &str = "openstack.region.name";
const MACHINE: &str = "openstack_exporter_host";

/// The region and the name of each machine of a cloud that was seen with something.
pub(super) struct MachinesSeen(HashSet<(String, String)>);

impl MachinesSeen {
    /// Whether the series with these labels is of one of them.
    pub(super) fn have(&self, labels: &SeriesAttributes) -> bool {
        let label = |key: &str| labels.get(key).cloned().unwrap_or_default();
        self.0.contains(&(label(REGION), label(MACHINE)))
    }
}

impl TelemetryMonitorEvaluator {
    /// The machines of the cloud that have `fact`. A read that fails fails the check: judging
    /// every machine would page for the ones that never had the part, and judging none would
    /// resolve what is open.
    pub(super) async fn machines_seen_with(
        &self,
        project_id: Uuid,
        cloud: &str,
        fact: &str,
    ) -> Result<MachinesSeen, sqlx::Error> {
        let machines: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT DISTINCT machine."regionName", machine."name"
               FROM "OpenStackResource" machine
               INNER JOIN "OpenStackCloud" cloud ON cloud."_id" = machine."openStackCloudId"
               WHERE machine."projectId" = $1
                 AND machine."kind" = 'ControlPlane'
                 AND machine."deletedAt" IS NULL
                 AND jsonb_typeof(machine."facts" -> $3::text) = 'string'
                 AND cloud."projectId" = $1
                 AND cloud."name" = $2
                 AND cloud."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(cloud)
        .bind(fact)
        .fetch_all(&self.pool)
        .await?;
        let machines = machines
            .into_iter()
            .map(|(region, name)| (region.unwrap_or_default(), name.unwrap_or_default()));
        Ok(MachinesSeen(machines.collect()))
    }
}
