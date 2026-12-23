//! The machines of an OpenStack cloud that had what a monitor looks for (`OpenStackMachinesSeen.ts`).
//!
//! A machine with nothing but OVN's databases reads exactly like one whose Open vSwitch stopped.
//! The cloud's inventory tells them apart: it keeps, for each machine, when each part of the
//! network was last seen there. So a monitor that alerts on a part that goes away names that fact
//! (`onlyWhereSeen`), and only the machines that have had the part are judged.

use super::TelemetryMonitorEvaluator;
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

/// The labels that say which machine of a cloud a series is of.
const REGION: &str = "openstack.region.name";
const MACHINE: &str = "openstack_exporter_host";

impl TelemetryMonitorEvaluator {
    /// Leaves in `series` those of the machines of the cloud that have `fact`. A read that fails
    /// fails the check: judging every machine would page for the ones that never had the part,
    /// and judging none would resolve what is open.
    pub(super) async fn keep_machines_seen_with(
        &self,
        project_id: Uuid,
        cloud: &str,
        fact: &str,
        series: &mut Vec<Value>,
    ) -> Result<(), sqlx::Error> {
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
        let machines: HashSet<(String, String)> = machines
            .into_iter()
            .map(|(region, name)| (region.unwrap_or_default(), name.unwrap_or_default()))
            .collect();
        series.retain(|series| {
            let label = |key: &str| {
                let value = series.get("labels").and_then(|labels| labels.get(key));
                value
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            machines.contains(&(label(REGION), label(MACHINE)))
        });
        Ok(())
    }
}
