//! Asking for an import (`DiscoveryImportRunner.start`, `startFromDiscoveredDevices`,
//! `startFromDevices`, `retry`, `stop`): what is asked is checked, its hosts are picked as the
//! person sees them, and the import is queued for its project's job. Nothing is made here.

use super::hosts::{DiscoveredHost, EndpointFacts, ExistingDevice, ImportScan};
use super::make::is_refusal;
use super::model::{
    key_of_host, mark_not_reached, read_results, ImportRow, ImportSettings, ImportSource,
    ImportStatus, MAX_DEVICES_PER_MONITOR_CREATION, MAX_HOSTS_PER_IMPORT, STOPPED_REASON,
};
use super::runner::{initial_results, read_scan, ImportError};
use super::store::{self, NewImport};
use crate::device_monitors::is_device_template_type;
use crate::network_alert_policy_engine::MonitorPlanCheck;
use crate::network_inventory::{
    assert_can_create_devices, assert_can_create_monitors, assert_can_read_devices,
    assert_can_read_discovered_devices, SEE_DISCOVERED_DEVICES_REFUSED_MESSAGE,
};
use crate::network_rules::DEVICE_MONITOR_TEMPLATE_TYPE_REFUSAL;
use crate::DomainError;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Devices one read takes (`DEVICE_READ_CHUNK_SIZE`).
const READ_CHUNK_SIZE: usize = 500;

/// Why an import cannot be started by nobody.
const NEEDS_A_PERSON: &str =
    "An import acts as the person who asks for it, so it needs a person signed in to the project.";
/// Why monitors cannot be made by nobody.
const MONITORS_NEED_A_PERSON: &str = "Creating monitors acts as the person who asks for it, so it needs a person signed in to the project.";

/// The person asking, and what reads and writes for them.
#[derive(Clone, Copy)]
pub struct Asker<'a> {
    /// The records' service, as the server reads them.
    pub service: &'a PgService,
    /// Its pool.
    pub pool: &'a PgPool,
    /// What projects' plans allow.
    pub plans: &'a MonitorPlanCheck,
    /// The project.
    pub project_id: Uuid,
    /// Who they are, and what they may do.
    pub props: &'a InteractionProps,
}

impl std::fmt::Debug for Asker<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Asker")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

fn bad(message: impl Into<String>) -> ImportError {
    ImportError::BadData(message.into())
}

fn refused(err: DomainError) -> ImportError {
    ImportError::NotAuthorized(err.to_string())
}

/// `1,234` (`toLocaleString("en-US")`).
fn grouped(count: usize) -> String {
    let digits = count.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// An id a request names, or `refusal`.
fn read_id(value: Option<&Value>, refusal: &str) -> Result<Uuid, ImportError> {
    value
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(js::trim(id)).ok())
        .ok_or_else(|| bad(refusal))
}

/// `readAddresses`: the hosts' addresses, each once.
fn read_addresses(value: Option<&Value>) -> Result<Vec<String>, ImportError> {
    const NONE: &str = "Select the hosts to import.";
    let mut addresses: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for item in value.and_then(Value::as_array).ok_or_else(|| bad(NONE))? {
        let address = js::trim(item.as_str().unwrap_or_default());
        if !address.is_empty() && js::length(address) <= 100 && seen.insert(address) {
            addresses.push(address.to_string());
        }
    }
    if addresses.is_empty() {
        return Err(bad(NONE));
    }
    if addresses.len() > MAX_HOSTS_PER_IMPORT {
        return Err(bad(format!(
            "One import brings in up to {} hosts, and {} are selected. Import them in parts: filter to a group, or search for a subnet, and import each.",
            grouped(MAX_HOSTS_PER_IMPORT),
            grouped(addresses.len())
        )));
    }
    Ok(addresses)
}

/// `readDeviceIds`: the devices to give monitors, each once.
fn read_device_ids(value: Option<&Value>) -> Result<Vec<Uuid>, ImportError> {
    const NONE: &str = "Select the devices to create monitors for.";
    let mut ids: Vec<Uuid> = Vec::new();
    let mut seen = HashSet::new();
    for item in value.and_then(Value::as_array).ok_or_else(|| bad(NONE))? {
        let id = item
            .as_str()
            .and_then(|id| Uuid::parse_str(js::trim(id)).ok());
        if let Some(id) = id.filter(|id| seen.insert(*id)) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Err(bad(NONE));
    }
    if ids.len() > MAX_DEVICES_PER_MONITOR_CREATION {
        return Err(bad(format!(
            "Monitors are created for up to {} devices at a time, and {} are selected. Narrow the list - by site, role or label - and create them in parts: devices that already have the template's monitor are left as they are.",
            grouped(MAX_DEVICES_PER_MONITOR_CREATION),
            grouped(ids.len())
        )));
    }
    Ok(ids)
}

/// `readDiscoveredDeviceIds`.
pub(crate) fn read_endpoint_ids(value: Option<&Value>) -> Result<Vec<Uuid>, ImportError> {
    let items = value
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| bad("Select the devices first."))?;
    let mut ids: Vec<Uuid> = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let id = read_id(
            Some(item),
            "One of the selected devices was not found. Refresh the list and select them again.",
        )?;
        if seen.insert(id) {
            ids.push(id);
        }
    }
    if ids.len() > MAX_HOSTS_PER_IMPORT {
        return Err(bad(format!(
            "Select at most {MAX_HOSTS_PER_IMPORT} devices at a time."
        )));
    }
    Ok(ids)
}

/// `assertScanHasResults`.
fn check_has_results(scan: &ImportScan) -> Result<(), ImportError> {
    let has_results = matches!(
        scan.status.as_deref(),
        Some("Completed" | "In Progress" | "Failed")
    ) && !scan.is_waiting_for_first_report();
    if has_results {
        Ok(())
    } else {
        Err(bad(
            "This scan has no results to import yet. Wait for it to report the hosts it finds.",
        ))
    }
}

/// `pickHosts`: the scan's hosts at `addresses`, one at each.
fn pick_hosts(scan: &ImportScan, addresses: &[String]) -> Vec<DiscoveredHost> {
    let wanted: HashSet<&str> = addresses.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    scan.hosts
        .iter()
        .filter(|host| {
            let address = super::hosts::host_address(host);
            !address.is_empty() && wanted.contains(address) && seen.insert(address.to_string())
        })
        .cloned()
        .collect()
}

impl Asker<'_> {
    fn user_id(&self, refusal: &str) -> Result<Uuid, ImportError> {
        self.props
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
            .ok_or_else(|| ImportError::NotAuthorized(refusal.to_string()))
    }

    /// The project's record `id` of a table, as the person may read it: `refusal` when they may
    /// read none.
    async fn read_as_person(
        &self,
        table_name: &str,
        id: Uuid,
        columns: &[&str],
        refusal: &str,
    ) -> Result<Option<PgRow>, ImportError> {
        let table = find_table(table_name)
            .ok_or_else(|| ImportError::Server(format!("No table {table_name} is known.")))?;
        let select: Map<String, Value> = columns
            .iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(id.to_string()));
        query.insert("projectId".to_string(), json!(self.project_id.to_string()));
        let found = self
            .service
            .find_by(table, query, Some(&select), None, 0, 1, self.props, false)
            .await
            .map_err(|err| {
                if is_refusal(&err) {
                    ImportError::NotAuthorized(refusal.to_string())
                } else {
                    ImportError::Server(err.to_string())
                }
            })?;
        Ok(found.rows.into_iter().next())
    }

    /// The name of the template the devices get monitors from (`readTemplateAsPerson`), which
    /// must be of a kind that can check a device.
    async fn template_name(&self, template_id: Uuid) -> Result<Option<String>, ImportError> {
        let template = self
            .read_as_person(
                "MonitorTemplate",
                template_id,
                &["_id", "templateName", "monitorType"],
                "You may not read this project's monitor templates, so you cannot pick one for the imported devices.",
            )
            .await?
            .ok_or_else(|| {
                bad("The monitor template was not found. It may have been deleted: pick another one.")
            })?;
        let text = |column: &str| template.get(column).and_then(Value::as_str);
        if !text("monitorType").is_some_and(is_device_template_type) {
            return Err(bad(DEVICE_MONITOR_TEMPLATE_TYPE_REFUSAL));
        }
        Ok(text("templateName").map(str::to_string))
    }

    /// Refuses when the project's plan has no room for a monitor (`ActiveMonitorLimit`).
    async fn check_plan(&self) -> Result<(), ImportError> {
        match self.plans.limit_refusal(self.pool, self.project_id).await {
            Ok(None) => Ok(()),
            Ok(Some(refusal)) => Err(ImportError::BadData(refusal)),
            Err(err) => Err(ImportError::Server(err)),
        }
    }

    fn check_may_import(&self, settings: &ImportSettings) -> Result<(), ImportError> {
        assert_can_create_devices(self.props).map_err(refused)?;
        if settings.monitor_template_id.is_some() {
            assert_can_create_monitors(self.props).map_err(refused)?;
        }
        Ok(())
    }

    async fn queue(&self, import: NewImport) -> Result<Uuid, ImportError> {
        store::queue_import(self.pool, &import)
            .await
            .map_err(ImportError::Server)
    }

    /// Imports a scan's hosts (`start`).
    pub async fn import_scan(&self, body: &Map<String, Value>) -> Result<Uuid, ImportError> {
        let user_id = self.user_id(NEEDS_A_PERSON)?;
        let scan_id = read_id(
            body.get("scanId"),
            "Pick the discovery scan to import from.",
        )?;
        let settings = ImportSettings::read(body.get("settings")).map_err(ImportError::BadData)?;
        let addresses = read_addresses(body.get("ipAddresses"))?;
        self.check_may_import(&settings)?;
        let scan = read_scan(self.service, self.project_id, scan_id, self.props, true).await?;
        check_has_results(&scan)?;
        let hosts = pick_hosts(&scan, &addresses);
        if hosts.is_empty() {
            return Err(bad("None of the selected hosts are in this scan's results any more. Close this window and open Review Results again to see what the scan has found."));
        }
        let monitor_template_name = match settings.monitor_template_id {
            Some(template_id) => {
                let name = self.template_name(template_id).await?;
                self.check_plan().await?;
                name
            }
            None => None,
        };
        self.queue(NewImport {
            project_id: self.project_id,
            scan_id: Some(scan_id),
            settings: settings.to_json(),
            results: initial_results(&hosts, Some(scan.use_short_device_names), &settings),
            hosts: json!(hosts),
            monitor_template_name,
            user_id,
            retry_of: None,
        })
        .await
    }

    /// The rows `ids` that the person's list has, as an import keeps them, in their order
    /// (`hostsFromDiscoveredDevices`), with how many of them it has.
    pub async fn endpoint_hosts(
        &self,
        ids: &[Uuid],
    ) -> Result<(Vec<DiscoveredHost>, usize), ImportError> {
        let table = find_table("NetworkEndpoint").ok_or_else(|| {
            ImportError::Server("No discovered devices are kept here.".to_string())
        })?;
        let ids = self
            .service
            .ids_read_among(table, ids, self.props)
            .await
            .map_err(|err| {
                if is_refusal(&err) {
                    ImportError::NotAuthorized(SEE_DISCOVERED_DEVICES_REFUSED_MESSAGE.to_string())
                } else {
                    ImportError::Server(err.to_string())
                }
            })?;
        let rows = sqlx::query(
            r#"SELECT e."_id", e."macAddress", e."ipAddress", e."hostname", e."vendor",
                      e."classification", e."siteId", d."probeId"
               FROM "NetworkEndpoint" e
               LEFT JOIN "NetworkDevice" d ON d."_id" = e."attachedNetworkDeviceId"
                 AND d."projectId" = e."projectId" AND d."deletedAt" IS NULL
               WHERE e."projectId" = $1 AND e."_id" = ANY($2) AND e."deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(&ids)
        .fetch_all(self.pool)
        .await?;
        let mut by_id: HashMap<Uuid, DiscoveredHost> = HashMap::new();
        for row in &rows {
            let given = |column: &str| -> Result<Option<String>, sqlx::Error> {
                let text: Option<String> = row.try_get(column)?;
                Ok(text
                    .map(|text| js::trim(&text).to_string())
                    .filter(|text| !text.is_empty()))
            };
            let id: Uuid = row.try_get("_id")?;
            let (mac, address) = (given("macAddress")?, given("ipAddress")?);
            let hostname = given("hostname")?;
            let Some(address) = address else {
                continue;
            };
            // `getDiscoveredDeviceName`: what a person classified it as, what its controller
            // calls it, its address, its MAC.
            let name = given("classification")?
                .or_else(|| hostname.clone())
                .unwrap_or_else(|| address.clone());
            let facts = EndpointFacts {
                endpoint_id: id.to_string(),
                name,
                mac_address: mac.unwrap_or_default(),
                site_id: row.try_get("siteId")?,
                probe_id: row.try_get("probeId")?,
                vendor: given("vendor")?,
                hostname,
            };
            by_id.insert(id, facts.to_host(&address));
        }
        let hosts = ids.iter().filter_map(|id| by_id.remove(id)).collect();
        Ok((hosts, rows.len()))
    }

    /// The hosts of the discovered devices a request names, as the person sees the list.
    pub async fn read_endpoints(
        &self,
        value: Option<&Value>,
    ) -> Result<(Vec<DiscoveredHost>, usize), ImportError> {
        let ids = read_endpoint_ids(value)?;
        assert_can_read_discovered_devices(self.props).map_err(refused)?;
        self.endpoint_hosts(&ids).await
    }

    /// Refuses a role or SNMP credentials the person may not read, or that are gone
    /// (`assertDiscoveredDeviceSettingsReadable`).
    async fn check_settings_readable(&self, settings: &ImportSettings) -> Result<(), ImportError> {
        if let Some(role_id) = settings.network_device_role_id {
            self.read_as_person(
                "NetworkDeviceRole",
                role_id,
                &["_id"],
                "You may not read this project's device roles, so you cannot say what the devices are.",
            )
            .await?
            .ok_or_else(|| {
                bad("This device role was not found. It may have been deleted: pick another one.")
            })?;
        }
        if let Some(profile_id) = settings.snmp_credential_profile_id {
            self.read_as_person(
                "NetworkSnmpCredentialProfile",
                profile_id,
                &["_id"],
                "You may not read this project's SNMP credentials, so you cannot pick them for the imported devices.",
            )
            .await?
            .ok_or_else(|| {
                bad("These SNMP credentials were not found. They may have been deleted: pick others.")
            })?;
        }
        Ok(())
    }

    /// Imports discovered devices (`startFromDiscoveredDevices`).
    pub async fn import_endpoints(&self, body: &Map<String, Value>) -> Result<Uuid, ImportError> {
        let user_id = self.user_id(NEEDS_A_PERSON)?;
        let ids = read_endpoint_ids(body.get("endpointIds"))?;
        let settings = ImportSettings::read(body.get("settings")).map_err(ImportError::BadData)?;
        assert_can_read_discovered_devices(self.props).map_err(refused)?;
        self.check_may_import(&settings)?;
        self.check_settings_readable(&settings).await?;
        let (hosts, listed) = self.endpoint_hosts(&ids).await?;
        if hosts.is_empty() {
            return Err(bad(if listed == 0 {
                "None of the selected devices are in the Discovered Devices list any more. Refresh the list and select them again."
            } else {
                "None of the selected devices has an IP address, so OneUptime cannot check them. A device is listed with its address once a router's ARP table or a network controller reports one."
            }));
        }
        let monitor_template_name = match settings.monitor_template_id {
            Some(template_id) => {
                let name = self.template_name(template_id).await?;
                self.check_plan().await?;
                name
            }
            None => None,
        };
        self.queue(NewImport {
            project_id: self.project_id,
            scan_id: None,
            settings: settings.to_json(),
            results: initial_results(&hosts, None, &settings),
            hosts: json!(hosts),
            monitor_template_name,
            user_id,
            retry_of: None,
        })
        .await
    }

    /// Gives devices in the list monitors (`startFromDevices`).
    pub async fn monitor_devices(&self, body: &Map<String, Value>) -> Result<Uuid, ImportError> {
        let user_id = self.user_id(MONITORS_NEED_A_PERSON)?;
        let ids = read_device_ids(body.get("deviceIds"))?;
        let template_id = read_id(
            body.get("monitorTemplateId"),
            "Pick the monitor template to create the monitors from.",
        )?;
        assert_can_read_devices(self.props).map_err(refused)?;
        assert_can_create_monitors(self.props).map_err(refused)?;
        let monitor_template_name = self.template_name(template_id).await?;
        let hosts = self.device_hosts(&ids).await?;
        if hosts.is_empty() {
            return Err(bad("None of the selected devices are in the Devices list any more. Refresh the list and select them again."));
        }
        self.check_plan().await?;
        let settings = ImportSettings {
            apply_vendor_templates: false,
            monitor_template_id: Some(template_id),
            ..ImportSettings::default()
        };
        self.queue(NewImport {
            project_id: self.project_id,
            scan_id: None,
            settings: settings.to_json(),
            results: initial_results(&hosts, None, &settings),
            hosts: json!(hosts),
            monitor_template_name,
            user_id,
            retry_of: None,
        })
        .await
    }

    /// The devices `ids` the person may read, as an import keeps them, in their order
    /// (`readDevicesAsPerson`).
    async fn device_hosts(&self, ids: &[Uuid]) -> Result<Vec<DiscoveredHost>, ImportError> {
        let table = find_table("NetworkDevice")
            .ok_or_else(|| ImportError::Server("No network devices are kept here.".to_string()))?;
        let select: Map<String, Value> = ["_id", "name", "hostname"]
            .into_iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let mut by_id: HashMap<Uuid, DiscoveredHost> = HashMap::new();
        for chunk in ids.chunks(READ_CHUNK_SIZE) {
            let wanted: Vec<String> = chunk.iter().map(ToString::to_string).collect();
            let mut query = Map::new();
            query.insert("projectId".to_string(), json!(self.project_id.to_string()));
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": wanted }),
            );
            query.insert("isArchived".to_string(), Value::Bool(false));
            let limit = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
            let found = self
                .service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    None,
                    0,
                    limit,
                    self.props,
                    false,
                )
                .await
                .map_err(|err| {
                    if is_refusal(&err) {
                        ImportError::NotAuthorized(
                            crate::network_inventory::READ_DEVICES_REFUSED_MESSAGE.to_string(),
                        )
                    } else {
                        ImportError::Server(err.to_string())
                    }
                })?;
            for row in found.rows {
                let text = |column: &str| {
                    row.get(column)
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                };
                let id = text("_id").and_then(|id| Uuid::parse_str(id).ok());
                if let (Some(device_id), Some(hostname)) = (id, text("hostname")) {
                    let existing = ExistingDevice {
                        device_id,
                        name: text("name").unwrap_or(hostname).to_string(),
                    };
                    by_id.insert(device_id, existing.to_host(hostname));
                }
            }
        }
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }

    /// Tries the hosts an import could not bring in again, as an import of their own
    /// (`retry`).
    pub async fn retry(&self, earlier: &ImportRow) -> Result<Uuid, ImportError> {
        let user_id = self.user_id(NEEDS_A_PERSON)?;
        if earlier.status.is_active() {
            return Err(bad("This import is still running. Its failed hosts can be tried again once it finishes."));
        }
        let settings =
            ImportSettings::read(Some(&earlier.settings)).map_err(ImportError::BadData)?;
        let source = earlier.source();
        if source == ImportSource::Devices {
            assert_can_read_devices(self.props).map_err(refused)?;
        } else {
            assert_can_create_devices(self.props).map_err(refused)?;
        }
        if settings.monitor_template_id.is_some() {
            assert_can_create_monitors(self.props).map_err(refused)?;
        }
        let retryable: HashSet<String> = read_results(Some(&earlier.results))
            .iter()
            .filter(|result| result.is_retryable())
            .map(super::model::HostResult::key)
            .collect();
        let hosts: Vec<DiscoveredHost> = super::hosts::normalize_hosts(&earlier.hosts)
            .into_iter()
            .filter(|host| retryable.contains(&key_of_host(host)))
            .collect();
        if hosts.is_empty() {
            return Err(bad(if source == ImportSource::Devices {
                "Every device was given its monitor or has one already, so there is nothing to try again."
            } else {
                "Every host of this import was imported, so there is nothing to try again."
            }));
        }
        let use_short_names = match earlier.scan_id {
            Some(scan_id) => Some(
                read_scan(self.service, self.project_id, scan_id, self.props, false)
                    .await?
                    .use_short_device_names,
            ),
            None => {
                if source == ImportSource::DiscoveredDevices {
                    assert_can_read_discovered_devices(self.props).map_err(refused)?;
                    self.check_settings_readable(&settings).await?;
                }
                None
            }
        };
        let monitor_template_name = match settings.monitor_template_id {
            Some(template_id) => self.template_name(template_id).await?,
            None => None,
        }
        .or_else(|| earlier.monitor_template_name.clone());
        self.queue(NewImport {
            project_id: self.project_id,
            scan_id: earlier.scan_id,
            settings: settings.to_json(),
            results: initial_results(&hosts, use_short_names, &settings),
            hosts: json!(hosts),
            monitor_template_name,
            user_id,
            retry_of: Some(earlier.id),
        })
        .await
    }

    /// Stops an import (`stop`): one that waits ends here; one under way ends at its next host.
    /// What it made is kept.
    pub async fn stop(&self, import: &ImportRow) -> Result<(), ImportError> {
        assert_can_create_devices(self.props).map_err(refused)?;
        if !import.status.is_active() {
            return Ok(());
        }
        store::request_stop(self.pool, import.id).await?;
        if import.status == ImportStatus::Queued {
            let results = mark_not_reached(&read_results(Some(&import.results)), STOPPED_REASON);
            store::end_import(self.pool, import.id, ImportStatus::Stopped, &results, None).await?;
        }
        Ok(())
    }

    /// The hosts of a scan a request names, as the person sees them, and whether their devices
    /// go by their short names: what the rules would name them is previewed of.
    pub async fn read_scan_hosts(
        &self,
        body: &Map<String, Value>,
    ) -> Result<(Vec<DiscoveredHost>, bool), ImportError> {
        let scan_id = read_id(
            body.get("scanId"),
            "Pick the discovery scan to import from.",
        )?;
        let addresses = read_addresses(body.get("ipAddresses"))?;
        let scan = read_scan(self.service, self.project_id, scan_id, self.props, true).await?;
        Ok((pick_hosts(&scan, &addresses), scan.use_short_device_names))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_selected_is_read_once_and_counted() {
        let addresses = json!([" 10.0.0.1 ", "10.0.0.1", 7, "", "10.0.0.2"]);
        assert_eq!(
            read_addresses(Some(&addresses)),
            Ok(vec!["10.0.0.1".to_string(), "10.0.0.2".to_string()])
        );
        assert_eq!(
            read_addresses(None),
            Err(bad("Select the hosts to import."))
        );
        let many: Vec<Value> = (0..5001).map(|n| json!(format!("10.0.{n}"))).collect();
        assert!(
            read_addresses(Some(&Value::Array(many))).is_err_and(|err| err
                .message()
                .contains("up to 5,000 hosts, and 5,001 are selected"))
        );
        let id = Uuid::from_u128(7).to_string();
        assert_eq!(
            read_device_ids(Some(&json!([id, id, "x"]))),
            Ok(vec![Uuid::from_u128(7)])
        );
        assert!(read_endpoint_ids(Some(&json!([id, "x"]))).is_err());
        assert!(read_endpoint_ids(Some(&json!([]))).is_err());
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::network_import::model::{DeviceOutcome, HostResult, MonitorOutcome};
    use crate::network_import::store::{end_import, read_import};
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn coverage_push_validation_bounds() {
        let too_many_devs: Vec<Value> = (0..=MAX_DEVICES_PER_MONITOR_CREATION)
            .map(|_| json!(Uuid::new_v4().to_string()))
            .collect();
        assert!(read_device_ids(Some(&Value::Array(too_many_devs))).is_err());
        assert!(read_device_ids(Some(&json!(["not-a-uuid"]))).is_err());
        let too_many_eps: Vec<Value> = (0..=MAX_HOSTS_PER_IMPORT)
            .map(|_| json!(Uuid::new_v4().to_string()))
            .collect();
        assert!(read_endpoint_ids(Some(&Value::Array(too_many_eps))).is_err());
        if let Some(pending_scan) = ImportScan::of_row(
            &json!({"_id": Uuid::new_v4().to_string(), "projectId": Uuid::new_v4().to_string(), "status": "Pending"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        ) {
            assert!(check_has_results(&pending_scan).is_err());
        }
    }

    #[tokio::test]
    async fn coverage_push_asker_scan_endpoints_devices_retry_stop_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let role_id = Uuid::new_v4();
        let snmp_id = Uuid::new_v4();
        let scan_id = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        let ep_ip_id = Uuid::new_v4();
        let ep_no_ip_id = Uuid::new_v4();
        let good_tpl_id = Uuid::new_v4();
        let bad_tpl_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'StartCo', $2, 1)"#)
            .bind(pid).bind(format!("st-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, 'st@acme.test', 'St', $2, 1)"#)
            .bind(uid).bind(format!("st-u-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, 'P1', $3, $3, '1.0', FALSE, 1)"#)
            .bind(probe_id).bind(pid).bind(format!("pr-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkDeviceRole" ("_id", "projectId", "name", "slug", "key", "version") VALUES ($1, $2, 'Router', $3, 'router', 1)"#)
            .bind(role_id).bind(pid).bind(format!("rl-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkSnmpCredentialProfile" ("_id", "projectId", "name", "version") VALUES ($1, $2, 'SNMP', 1)"#)
            .bind(snmp_id).bind(pid).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "probeId", "name", "slug", "hostname", "isArchived", "version")
               VALUES ($1, $2, $3, 'core-rtr', $4, '10.70.0.1', FALSE, 1)"#,
        )
        .bind(dev_id).bind(pid).bind(probe_id).bind(format!("dev-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "NetworkEndpoint" ("_id", "projectId", "attachedNetworkDeviceId", "macAddress", "ipAddress", "hostname", "version")
               VALUES ($1, $2, $3, 'aa:bb:cc:00:00:01', '10.70.0.10', 'ep-1', 1)"#,
        )
        .bind(ep_ip_id).bind(pid).bind(dev_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "NetworkEndpoint" ("_id", "projectId", "attachedNetworkDeviceId", "macAddress", "version")
               VALUES ($1, $2, $3, 'aa:bb:cc:00:00:02', 1)"#,
        )
        .bind(ep_no_ip_id).bind(pid).bind(dev_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug", "monitorType", "version")
               VALUES ($1, $2, 'Ping Tpl', $3, 'Ping', 1)"#,
        )
        .bind(good_tpl_id).bind(pid).bind(format!("gt-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug", "monitorType", "version")
               VALUES ($1, $2, 'Manual Tpl', $3, 'Manual', 1)"#,
        )
        .bind(bad_tpl_id).bind(pid).bind(format!("bt-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan"
               ("_id", "projectId", "probeId", "cidr", "status", "discoveredDevices", "version")
               VALUES ($1, $2, $3, '10.70.0.0/24', 'Completed', $4, 1)"#,
        )
        .bind(scan_id)
        .bind(pid)
        .bind(probe_id)
        .bind(json!([{"ipAddress": "10.70.0.2", "hostname": "sw-2", "isReachable": true}]))
        .execute(&pool)
        .await?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let plans = MonitorPlanCheck::off();
        let mut root_props = InteractionProps::root();
        root_props.tenant_id = Some(pid.to_string());
        root_props.user_id = Some(uid.to_string());
        root_props.user_tenant_access_permission.insert(
            pid.to_string(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![ou_db_pg::UserPermission {
                    permission: "ProjectOwner".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                }],
                is_sso_sign_in_awaited: false,
            },
        );
        let asker = Asker {
            service: &service,
            pool: &pool,
            plans: &plans,
            project_id: pid,
            props: &root_props,
        };
        assert!(format!("{asker:?}").contains("Asker"));

        // Missing user_id -> NotAuthorized
        let no_user_asker = Asker {
            props: &InteractionProps::root(),
            ..asker
        };
        assert!(no_user_asker.import_scan(&Map::new()).await.is_err());

        // import_scan: bad template type, missing template, empty match, valid
        let body = |tpl: Uuid, ips: Value| {
            json!({"scanId": scan_id.to_string(), "ipAddresses": ips, "settings": {"alerting": "MonitorTemplate", "monitorTemplateId": tpl.to_string()}})
                .as_object()
                .cloned()
                .unwrap_or_default()
        };
        assert!(asker
            .import_scan(&body(bad_tpl_id, json!(["10.70.0.2"])))
            .await
            .is_err());
        assert!(asker
            .import_scan(&body(Uuid::new_v4(), json!(["10.70.0.2"])))
            .await
            .is_err());
        assert!(asker
            .import_scan(&body(good_tpl_id, json!(["10.70.0.99"])))
            .await
            .is_err());
        let scan_imp = asker
            .import_scan(&body(good_tpl_id, json!(["10.70.0.2"])))
            .await;
        assert!(scan_imp.is_ok());

        // read_scan_hosts & read_endpoints
        let (picked, _) = asker
            .read_scan_hosts(&body(good_tpl_id, json!(["10.70.0.2"])))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(picked.len(), 1);
        let (eps, listed) = asker
            .read_endpoints(Some(&json!([
                ep_ip_id.to_string(),
                ep_no_ip_id.to_string()
            ])))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!((eps.len(), listed), (1, 2));

        // import_endpoints: missing role/snmp, missing endpoints, IP-less endpoint, valid
        let ep_body = |ids: Value, settings: Value| {
            json!({"endpointIds": ids, "settings": settings})
                .as_object()
                .cloned()
                .unwrap_or_default()
        };
        assert!(asker
            .import_endpoints(&ep_body(
                json!([ep_ip_id.to_string()]),
                json!({"networkDeviceRoleId": Uuid::new_v4().to_string()})
            ))
            .await
            .is_err());
        assert!(asker
            .import_endpoints(&ep_body(
                json!([ep_ip_id.to_string()]),
                json!({"snmpCredentialProfileId": Uuid::new_v4().to_string()})
            ))
            .await
            .is_err());
        assert!(asker
            .import_endpoints(&ep_body(json!([Uuid::new_v4().to_string()]), json!({})))
            .await
            .is_err());
        assert!(asker
            .import_endpoints(&ep_body(json!([ep_no_ip_id.to_string()]), json!({})))
            .await
            .is_err());
        let ep_imp_id = asker
            .import_endpoints(&ep_body(
                json!([ep_ip_id.to_string()]),
                json!({
                    "networkDeviceRoleId": role_id.to_string(),
                    "snmpCredentialProfileId": snmp_id.to_string(),
                    "monitorTemplateId": good_tpl_id.to_string()
                }),
            ))
            .await
            .ok()
            .ok_or("ep import failed")?;

        // monitor_devices: missing device -> BadData; valid -> Queued
        assert!(asker.monitor_devices(&json!({"deviceIds": [Uuid::new_v4().to_string()], "monitorTemplateId": good_tpl_id.to_string()}).as_object().cloned().unwrap_or_default()).await.is_err());
        let dev_imp_id = asker
            .monitor_devices(&json!({"deviceIds": [dev_id.to_string()], "monitorTemplateId": good_tpl_id.to_string()}).as_object().cloned().unwrap_or_default())
            .await
            .ok()
            .ok_or("dev import failed")?;

        // retry on active import -> BadData; stop -> Stopped; retry on stopped with retryable host -> Queued; retry when all done -> BadData
        let ep_row = read_import(&pool, ep_imp_id, true)
            .await?
            .ok_or("missing ep_row")?;
        assert!(asker.retry(&ep_row).await.is_err());
        assert!(asker.stop(&ep_row).await.is_ok());
        let stopped_row = read_import(&pool, ep_imp_id, true)
            .await?
            .ok_or("missing stopped")?;
        assert!(asker.stop(&stopped_row).await.is_ok());
        assert!(asker.retry(&stopped_row).await.is_ok());

        // Mark device import completed with no retryable hosts -> retry refused
        let ok_res = [HostResult {
            ip_address: "10.70.0.1".to_string(),
            existing_device_id: Some(dev_id.to_string()),
            device: DeviceOutcome::AlreadyAdded,
            monitor: MonitorOutcome::Created,
            ..HostResult::default()
        }];
        end_import(&pool, dev_imp_id, ImportStatus::Completed, &ok_res, None).await?;
        let done_dev = read_import(&pool, dev_imp_id, true)
            .await?
            .ok_or("missing done_dev")?;
        assert!(asker.retry(&done_dev).await.is_err());

        Ok(())
    }
}
