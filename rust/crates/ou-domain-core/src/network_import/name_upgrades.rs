//! The better name a later scan finds for a device discovery named (OneUptime issue #7010), as
//! Node's `DiscoveredNameUpgrade` and `RunImportedDeviceNaming` find it: a device that went by
//! its address or its DNS name gets its own name once it answers with one, or the one a naming
//! rule makes of it. One a person or a naming rule named keeps its name, and so does one whose
//! address may be another machine's by now. Only the devices the scan's probe knows are named:
//! another site's device at an address is another machine.

use super::details::is_same_dns_name;
use super::devices::ListedDevice;
use super::hosts::{
    choose_host_name, device_name, fallback_device_name, has_usable_address, host_address,
    host_text, DiscoveredHost, ImportScan,
};
use super::names::{normalize_dns_name, DeviceNameSource};
use crate::network_naming::{load_context, NamingOutcome};
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_runtime::job_failures::one_failed;
use serde_json::json;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Devices one pass renames (`MAX_DEVICE_RENAMES_PER_SCAN_PASS`).
const MAX_RENAMES_PER_PASS: usize = 2000;
/// Addresses one read looks up (`RUN_IMPORTED_DEVICE_LOOKUP_CHUNK_SIZE`).
const LOOKUP_CHUNK_SIZE: usize = 500;

/// A device at a scan's addresses (`DiscoveredNameDeviceRow`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedDevice {
    /// The device.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Its address.
    pub hostname: String,
    /// Its DNS name.
    pub dns_name: String,
    /// The name discovery gave it.
    pub discovered_name: String,
    /// Where that came from.
    pub source: Option<DeviceNameSource>,
    /// The name a rule gave it.
    pub rule_assigned_name: String,
    /// The site it is in.
    pub site_id: Option<Uuid>,
    /// When it was made.
    pub created_at: Option<DateTime<Utc>>,
}

/// A better name for a device (`DiscoveredDeviceRenamePlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePlan<'a> {
    /// The device.
    pub device: NamedDevice,
    /// What the scan found at its address.
    pub host: &'a DiscoveredHost,
    /// The names to give it, the first that is free.
    pub candidates: Vec<String>,
    /// Where they come from.
    pub source: Option<DeviceNameSource>,
    /// The DNS name to keep on it, when it has none.
    pub dns_name: Option<String>,
}

/// The best named host at each address (`getBestNamedHostsByAddress`).
fn best_hosts(hosts: &[DiscoveredHost]) -> HashMap<&str, (&DiscoveredHost, DeviceNameSource)> {
    let mut best: HashMap<&str, (&DiscoveredHost, DeviceNameSource)> = HashMap::new();
    for host in hosts.iter().filter(|host| has_usable_address(host)) {
        let Some(source) = choose_host_name(host, false).map(|choice| choice.source) else {
            continue;
        };
        let current = best.get(host_address(host)).map(|(_, source)| *source);
        if current.is_none_or(|current| source.is_better_than(current)) {
            best.insert(host_address(host), (host, source));
        }
    }
    best
}

/// `isHostStillTheDevice`: whether a device with a DNS name is what answers at its address now.
fn is_still_the_device(device: &NamedDevice, host: &DiscoveredHost) -> bool {
    let known = if device.dns_name.is_empty() && device.source == Some(DeviceNameSource::DnsName) {
        &device.discovered_name
    } else {
        &device.dns_name
    };
    known.is_empty()
        || normalize_dns_name(host_text(host, "dnsHostname"))
            .is_some_and(|reported| is_same_dns_name(known, &reported))
}

/// `buildRenameCandidateNames`: the host's name, then that name with its address.
fn candidates(host: &DiscoveredHost, short: bool, except: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::with_capacity(2);
    for name in [device_name(host, short), fallback_device_name(host, short)] {
        let name = name.trim().to_string();
        let lower = name.to_lowercase();
        if !name.is_empty()
            && lower != except.to_lowercase()
            && !names.iter().any(|listed| listed.to_lowercase() == lower)
        {
            names.push(name);
        }
    }
    names
}

/// `getDnsNameToFill`.
fn dns_name_to_fill(device: &NamedDevice, host: &DiscoveredHost) -> Option<String> {
    device
        .dns_name
        .is_empty()
        .then(|| normalize_dns_name(host_text(host, "dnsHostname")))
        .flatten()
}

/// The devices in the order they are renamed (`compareRenameOrder`): the oldest first, so it
/// gets the name two of them would take.
fn in_order(mut devices: Vec<&NamedDevice>) -> Vec<&NamedDevice> {
    devices.sort_by(|a, b| {
        let key = |device: &NamedDevice| {
            (
                device.created_at.unwrap_or(DateTime::<Utc>::MAX_UTC),
                device.hostname.clone(),
                device.id,
            )
        };
        key(a).cmp(&key(b))
    });
    devices.dedup_by_key(|device| device.id);
    devices
}

/// `planDiscoveredNameUpgrades`: the devices still called what discovery called them that the
/// scan found a better name for.
pub fn plan_upgrades<'a>(scan: &'a ImportScan, devices: &[NamedDevice]) -> Vec<RenamePlan<'a>> {
    let best = best_hosts(&scan.hosts);
    let mut plans = Vec::new();
    for device in in_order(devices.iter().collect()) {
        let (Some(&(host, found)), Some(source)) =
            (best.get(device.hostname.as_str()), device.source)
        else {
            continue;
        };
        let is_named_by_discovery = !device.name.is_empty()
            && device.name == device.discovered_name
            && device.name != device.rule_assigned_name;
        if !is_named_by_discovery
            || !found.is_better_than(source)
            || !is_still_the_device(device, host)
        {
            continue;
        }
        let candidates = candidates(host, scan.use_short_device_names, "");
        if !candidates.is_empty() {
            plans.push(RenamePlan {
                device: device.clone(),
                host,
                candidates,
                source: Some(found),
                dns_name: dns_name_to_fill(device, host),
            });
        }
    }
    plans
}

/// `planRunImportedDeviceRenames`: the devices made under their address while the scan's run
/// was still on, from before where a name came from was kept.
pub fn plan_run_renames<'a>(scan: &'a ImportScan, devices: &[NamedDevice]) -> Vec<RenamePlan<'a>> {
    let (Some(started), Some(completed)) = (scan.started_at, scan.completed_at) else {
        return Vec::new();
    };
    let short = scan.use_short_device_names;
    let mut named: HashMap<&str, &DiscoveredHost> = HashMap::new();
    for host in scan.hosts.iter().filter(|host| has_usable_address(host)) {
        let name = device_name(host, short);
        if !name.trim().is_empty()
            && name.trim().to_lowercase() != host_address(host).to_lowercase()
        {
            named.entry(host_address(host)).or_insert(host);
        }
    }
    let mut plans = Vec::new();
    for device in in_order(devices.iter().collect()) {
        let Some(&host) = named.get(device.hostname.as_str()) else {
            continue;
        };
        let is_made_meanwhile = device
            .created_at
            .is_some_and(|at| at >= started && at <= completed);
        if device.source.is_some()
            || !is_made_meanwhile
            || device.name.to_lowercase() != device.hostname.to_lowercase()
        {
            continue;
        }
        plans.push(RenamePlan {
            device: device.clone(),
            host,
            candidates: candidates(host, short, &device.name),
            source: choose_host_name(host, false).map(|choice| choice.source),
            dns_name: dns_name_to_fill(device, host),
        });
    }
    plans
}

/// Those of the devices `ids` that discovery named less well than it can, and those made since
/// `made_since` (`readDevicesAtAddresses`).
async fn devices_to_name(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
    made_since: Option<DateTime<Utc>>,
) -> Result<Vec<NamedDevice>, sqlx::Error> {
    let mut devices = Vec::new();
    for chunk in ids.chunks(LOOKUP_CHUNK_SIZE) {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "hostname", "dnsName", "discoveredName",
                      "discoveredNameSource", "ruleAssignedName", "siteId", "createdAt"
               FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                 AND ("discoveredNameSource" IN ('netbios-name', 'dns-name', 'address')
                      OR "createdAt" >= $3)"#,
        )
        .bind(project_id)
        .bind(chunk)
        .bind(made_since)
        .fetch_all(pool)
        .await?;
        for row in &rows {
            let text = |column: &str| -> Result<String, sqlx::Error> {
                let text: Option<String> = row.try_get(column)?;
                Ok(text.unwrap_or_default().trim().to_string())
            };
            devices.push(NamedDevice {
                id: row.try_get("_id")?,
                name: text("name")?,
                hostname: text("hostname")?,
                dns_name: text("dnsName")?,
                discovered_name: text("discoveredName")?,
                source: DeviceNameSource::read(Some(&text("discoveredNameSource")?)),
                rule_assigned_name: text("ruleAssignedName")?,
                site_id: row.try_get("siteId")?,
                created_at: row.try_get("createdAt")?,
            });
        }
    }
    Ok(devices)
}

/// The first of `names` that no other device of the project has, nor one that was just renamed:
/// their names are `taken`.
async fn first_free(
    pool: &PgPool,
    project_id: Uuid,
    device: Uuid,
    names: &[String],
    taken: &HashSet<String>,
) -> Result<Option<String>, sqlx::Error> {
    for name in names {
        if taken.contains(&name.to_lowercase()) {
            continue;
        }
        let is_held: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "NetworkDevice"
                 WHERE "projectId" = $1 AND lower(btrim("name")) = lower($2) AND "_id" <> $3
                   AND "deletedAt" IS NULL)"#,
        )
        .bind(project_id)
        .bind(name)
        .bind(device)
        .fetch_one(pool)
        .await?;
        if !is_held {
            return Ok(Some(name.clone()));
        }
    }
    Ok(None)
}

/// Gives those of `known`, the devices the scan's probe knows at the addresses it found
/// something at, that a finished scan found better names for the names an import would give them
/// now (`improveDiscoveredDeviceNames`): the one a naming rule makes, else the first the scan
/// found that no other device has. Returns how many it renamed.
pub(super) async fn improve_names(
    service: &PgService,
    pool: &PgPool,
    scan: &ImportScan,
    known: &[ListedDevice],
) -> Result<u64, DbError> {
    let db = |err: sqlx::Error| DbError::Database(err.to_string());
    if scan.status.as_deref() != Some("Completed") {
        return Ok(0);
    }
    let named: HashSet<&str> = scan
        .hosts
        .iter()
        .filter(|host| {
            has_usable_address(host)
                && choose_host_name(host, false)
                    .is_some_and(|choice| choice.source != DeviceNameSource::Address)
        })
        .map(host_address)
        .collect();
    let is_named = |device: &&ListedDevice| {
        let address = device.hostname.as_deref();
        address.is_some_and(|address| named.contains(address))
    };
    let ids: Vec<Uuid> = known
        .iter()
        .filter(is_named)
        .map(|device| device.id)
        .collect();
    let devices = devices_to_name(pool, scan.project_id, &ids, scan.started_at)
        .await
        .map_err(db)?;
    let mut plans = plan_upgrades(scan, &devices);
    plans.extend(plan_run_renames(scan, &devices));
    if plans.is_empty() {
        return Ok(0);
    }
    let mut naming = load_context(pool, scan.project_id).await.map_err(db)?;
    let table = find_table("NetworkDevice")
        .ok_or_else(|| DbError::NotFound("NetworkDevice".to_string()))?;
    let mut taken: HashSet<String> = HashSet::new();
    let mut worked_on: HashSet<Uuid> = HashSet::new();
    let (mut renamed, mut tried) = (0u64, 0usize);
    for plan in plans {
        let device = &plan.device;
        if !worked_on.insert(device.id) {
            continue;
        }
        if tried >= MAX_RENAMES_PER_PASS {
            tracing::warn!(
                project_id = %scan.project_id,
                "Auto-import: scan {} reached the cap of {MAX_RENAMES_PER_PASS} device renames in one pass; the other devices keep the name they have until a later scan names them.",
                scan.id
            );
            break;
        }
        let by_rule = naming
            .as_mut()
            .map(|naming| naming.name_known_host(plan.host, scan.use_short_device_names, device))
            .filter(|named| {
                let outcome = named.result.outcome;
                matches!(outcome, NamingOutcome::Named | NamingOutcome::FollowsRules)
            });
        let name = match by_rule.as_ref().and_then(|named| named.result.name.clone()) {
            Some(name) => Some(name),
            None => first_free(pool, scan.project_id, device.id, &plan.candidates, &taken)
                .await
                .map_err(db)?,
        };
        let Some(name) = name else {
            continue;
        };
        tried += 1;
        let mut data = PgRow::new();
        data.insert("name".to_string(), json!(name));
        let mut discovered_name = &name;
        if let Some(named) = &by_rule {
            data.insert("ruleAssignedName".to_string(), json!(name));
            discovered_name = &named.discovered_name;
            if let Some(site_id) = named.site_id.filter(|id| Some(*id) != device.site_id) {
                data.insert("siteId".to_string(), json!(site_id.to_string()));
            }
        }
        if let Some(source) = plan.source {
            data.insert("discoveredName".to_string(), json!(discovered_name));
            data.insert("discoveredNameSource".to_string(), json!(source.as_str()));
        }
        if let Some(dns_name) = plan.dns_name {
            data.insert("dnsName".to_string(), json!(dns_name));
        }
        match service
            .update_one_by_id(table, device.id, data, None, &InteractionProps::root())
            .await
        {
            Ok(_) => {
                if let Some(naming) = naming.as_mut() {
                    naming.hold(&name);
                }
                taken.insert(name.to_lowercase());
                renamed += 1;
            }
            Err(err) => {
                tracing::error!(
                    project_id = %scan.project_id,
                    "Auto-import: could not rename network device {} after scan {} found a better name for it: {err}",
                    device.id,
                    scan.id
                );
                one_failed("network devices", &err);
            }
        }
    }
    Ok(renamed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_import::devices::known_devices;
    use crate::network_import::hosts::normalize_hosts;

    fn at(minute: i64) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp(1_790_000_000 + minute * 60, 0)
    }

    fn scan(hosts: serde_json::Value) -> Option<ImportScan> {
        let row = json!({
            "_id": Uuid::from_u128(5).to_string(),
            "projectId": Uuid::from_u128(2).to_string(),
            "status": "Completed",
            "startedAt": at(0).map(|at| at.to_rfc3339()),
            "completedAt": at(10).map(|at| at.to_rfc3339()),
        });
        let mut scan = ImportScan::of_row(row.as_object()?)?;
        scan.hosts = normalize_hosts(&hosts);
        Some(scan)
    }

    fn device(name: &str, source: &str) -> NamedDevice {
        NamedDevice {
            id: Uuid::from_u128(1),
            name: name.to_string(),
            hostname: "10.0.0.9".to_string(),
            discovered_name: name.to_string(),
            source: DeviceNameSource::read(Some(source)),
            created_at: at(-600),
            ..NamedDevice::default()
        }
    }

    fn names<'a>(plans: &'a [RenamePlan<'_>]) -> Vec<&'a str> {
        plans
            .iter()
            .filter_map(|plan| plan.candidates.first())
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn a_device_discovery_named_gets_the_better_name_found_since() -> Result<(), &'static str> {
        let scan = scan(json!([
            { "ipAddress": "10.0.0.9", "sysName": "core-1", "dnsHostname": "core-1.example.com" }
        ]))
        .ok_or("the scan reads")?;
        let plans = plan_upgrades(&scan, &[device("10.0.0.9", "address")]);
        assert_eq!(names(&plans), ["core-1"]);
        assert_eq!(plans[0].candidates[1], "core-1 (10.0.0.9)");
        assert_eq!(plans[0].source, Some(DeviceNameSource::SystemName));
        assert_eq!(plans[0].dns_name.as_deref(), Some("core-1.example.com"));
        // Its own name already, a person's name, or a rule's.
        assert!(plan_upgrades(&scan, &[device("core-1", "system-name")]).is_empty());
        let mut by_person = device("10.0.0.9", "address");
        by_person.name = "Front desk".to_string();
        let mut by_rule = device("10.0.0.9", "address");
        by_rule.rule_assigned_name = "10.0.0.9".to_string();
        assert!(plan_upgrades(&scan, &[by_person, by_rule]).is_empty());
        // The address is another machine's now.
        assert!(plan_upgrades(&scan, &[device("ap-7.example.com", "dns-name")]).is_empty());
        assert_eq!(
            names(&plan_upgrades(
                &scan,
                &[device("core-1.example.com", "dns-name")]
            )),
            ["core-1"]
        );
        Ok(())
    }

    #[test]
    fn a_device_made_under_its_address_during_the_run_is_named_once_it_is_over(
    ) -> Result<(), &'static str> {
        let scan = scan(json!([{ "ipAddress": "10.0.0.9", "sysName": "core-1" }]))
            .ok_or("the scan reads")?;
        let mut made = device("10.0.0.9", "");
        made.created_at = at(5);
        assert_eq!(names(&plan_run_renames(&scan, &[made.clone()])), ["core-1"]);
        made.created_at = at(11);
        assert!(plan_run_renames(&scan, &[made]).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn improve_names_upgrades_address_named_device_in_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'NameUp', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("nu-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" (
                   "_id", "projectId", "name", "slug", "hostname",
                   "discoveredName", "discoveredNameSource", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, '10.77.0.9', $3, '10.77.0.9', '10.77.0.9', 'address', NOW(), NOW(), 1)"#,
        )
        .bind(dev_id)
        .bind(pid)
        .bind(format!("nd-{}", dev_id.simple()))
        .execute(&pool)
        .await?;
        let held_dev_id = Uuid::new_v4();
        let colliding_dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" (
                   "_id", "projectId", "name", "slug", "hostname",
                   "discoveredName", "discoveredNameSource", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $3, 'taken-sw', $4, '10.77.0.8', 'taken-sw', 'sysName', NOW(), NOW(), 1),
                   ($2, $3, '10.77.0.10', $5, '10.77.0.10', '10.77.0.10', 'address', NOW(), NOW(), 1)"#,
        )
        .bind(held_dev_id)
        .bind(colliding_dev_id)
        .bind(pid)
        .bind(format!("nd-h-{}", held_dev_id.simple()))
        .bind(format!("nd-c-{}", colliding_dev_id.simple()))
        .execute(&pool)
        .await?;

        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": pid.to_string(),
            "status": "Completed",
            "startedAt": (chrono::Utc::now() - chrono::Duration::minutes(5)).to_rfc3339(),
            "completedAt": chrono::Utc::now().to_rfc3339(),
        });
        let mut s = ImportScan::of_row(row.as_object().ok_or("obj")?).ok_or("scan")?;
        s.hosts = normalize_hosts(&json!([
            {
                "ipAddress": "10.77.0.9",
                "sysName": "core-sw-77",
                "dnsHostname": "core-sw-77.acme.internal"
            },
            {
                "ipAddress": "10.77.0.10",
                "sysName": "taken-sw"
            }
        ]));
        let addresses = ["10.77.0.9".to_string(), "10.77.0.10".to_string()];
        let known = known_devices(&pool, pid, &addresses, None).await?;
        assert_eq!(known.len(), 2);
        let renamed = improve_names(&service, &pool, &s, &known).await?;
        assert!(renamed >= 1);
        // Nothing is known at the addresses: nothing is renamed.
        assert_eq!(improve_names(&service, &pool, &s, &[]).await?, 0);

        // Non-completed scan returns 0 immediately
        s.status = Some("Running".into());
        assert_eq!(improve_names(&service, &pool, &s, &known).await?, 0);
        Ok(())
    }
}
