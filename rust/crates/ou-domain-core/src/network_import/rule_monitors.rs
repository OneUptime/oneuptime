//! The monitors that an auto import rule's devices have from the template the rule uses: those
//! that go along when the rule gets another template
//! (`MonitorTemplateChangeRunner.readAutoImportRuleMonitorIds`).

use super::auto_import::{
    enabled_rules, rule_by_id, scans_with_results, ImportRule, MAX_SCANS_PER_RULE_RUN,
};
use super::devices::{devices_at, SeenDevice};
use super::hosts::{has_usable_address, host_address, normalize_hosts};
use crate::infra_jobs::discovery_scans::DISCOVERY_SCAN_STARTED_MESSAGE;
use crate::network_rule_matching::{
    evaluate_auto_import_host, AutoImportHostEvaluation, AutoImportRuleCandidate,
    DiscoveredHostFacts,
};
use async_trait::async_trait;
use ou_workers::AutoImportRuleMonitors;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// The monitors of a server's auto import rules, for the job that moves them.
#[derive(Debug, Clone)]
pub struct RuleMonitors(PgPool);

impl RuleMonitors {
    /// Those of the server whose database `pool` is.
    pub fn new(pool: PgPool) -> Self {
        Self(pool)
    }
}

#[async_trait]
impl AutoImportRuleMonitors for RuleMonitors {
    async fn of_rule(&self, project_id: Uuid, rule_id: Uuid) -> Result<Vec<Uuid>, String> {
        monitors_of_rule(&self.0, project_id, rule_id)
            .await
            .map_err(|err| err.to_string())
    }
}

/// The monitors the project's rule `rule_id` would give a second one beside, were it given
/// another template without moving them: made from the template it uses and still linked to it,
/// on a device that a run of the rule reaches, and no alert policy's.
pub(crate) async fn monitors_of_rule(
    pool: &PgPool,
    project_id: Uuid,
    rule_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let Some(rule) = rule_by_id(pool, project_id, rule_id).await? else {
        return Ok(Vec::new());
    };
    let Some(template_id) = rule.monitor_template_id else {
        return Ok(Vec::new());
    };
    let devices = devices_it_reaches(pool, project_id, rule).await?;
    if devices.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "projectId" = $1 AND "monitorTemplateId" = $2
             AND COALESCE("createdFromMonitorTemplateId", $2) = $2
             AND "autoProvisionedNetworkDeviceId" = ANY($3)
             AND "networkAlertPolicyId" IS NULL AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(devices)
    .fetch_all(pool)
    .await
}

/// The devices a run of `rule` reaches (`findDeviceIdsTheRuleReaches`): those of the hosts it
/// imports from the project's scans, unless an exclusion rule vetoes them.
async fn devices_it_reaches(
    pool: &PgPool,
    project_id: Uuid,
    rule: ImportRule,
) -> Result<Vec<Uuid>, sqlx::Error> {
    if rule.candidate.is_exclusion {
        return Ok(Vec::new());
    }
    let mut candidates: Vec<AutoImportRuleCandidate> = vec![rule.candidate];
    candidates.extend(
        enabled_rules(pool, project_id)
            .await?
            .into_iter()
            .map(|rule| rule.candidate)
            .filter(|candidate| candidate.is_exclusion),
    );
    let mut devices: HashSet<Uuid> = HashSet::new();
    for scan_id in scans_with_results(pool, project_id, MAX_SCANS_PER_RULE_RUN).await? {
        // While its first hosts are awaited, a scan has those of the run before.
        let Some(scan) = sqlx::query(
            r#"SELECT "probeId", "discoveredDevices" FROM "NetworkDeviceDiscoveryScan"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND ("status" = 'Completed'
                      OR ("status" = 'In Progress' AND "statusMessage" IS DISTINCT FROM $2))"#,
        )
        .bind(scan_id)
        .bind(DISCOVERY_SCAN_STARTED_MESSAGE)
        .fetch_optional(pool)
        .await?
        else {
            continue;
        };
        let hosts: Option<Value> = scan.try_get("discoveredDevices")?;
        let mut addresses: Vec<String> = Vec::new();
        for host in normalize_hosts(&hosts.unwrap_or_default()) {
            if !has_usable_address(&host) {
                continue;
            }
            let address = host_address(&host).to_string();
            let facts = DiscoveredHostFacts::of(&Value::Object(host));
            if let AutoImportHostEvaluation::Imported(_) =
                evaluate_auto_import_host(project_id, &candidates, &facts)
            {
                addresses.push(address);
            }
        }
        let seen = devices_at(pool, project_id, &addresses, scan.try_get("probeId")?).await?;
        devices.extend(seen.into_values().filter_map(|seen| match seen {
            SeenDevice::Device(device) => Some(device.id),
            SeenDevice::Ambiguous => None,
        }));
    }
    Ok(devices.into_iter().collect())
}
