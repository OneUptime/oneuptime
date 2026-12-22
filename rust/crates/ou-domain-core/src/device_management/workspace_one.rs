//! Workspace ONE's fleet (Node's `WorkspaceOne/WorkspaceOneConnector` and
//! `WorkspaceOneParsers`): the enrolled devices of the organization group OneUptime's role is
//! at, with when each was last seen, and the apps on a device. The tenant's API has a daily
//! quota shared with everything else that uses it, so a read asks for the apps of a few
//! devices only.

use super::api::{Api, Failure, Stop};
use super::device::{
    compact, first, gigabytes, mac, number, object, real_date, short, text, whole, Details,
    FleetRead, Platform, ProviderApp, ProviderCheckIn, ProviderDevice, ProviderGroup,
    CUT_SHORT_WARNING, LONG_TEXT, MAX_IP_ADDRESSES,
};
use crate::cloud_savings::cloud::FailureKind;
use crate::network_controller::meraki::encode;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::collections::HashSet;

const PAGE_SIZE: usize = 500;
const MAX_DEVICE_PAGES: usize = 200;
const MAX_APP_PAGES: usize = 10;
/// The devices whose apps one read asks for (`WORKSPACE_ONE_MAX_APP_DEVICES_PER_READ`).
pub const MAX_APP_DEVICES_PER_READ: usize = 25;

/// `readWorkspaceOnePage`: a page's items and how many there are in all; `None` for an answer
/// that is no page.
fn read_page(status: u16, body: Option<&Value>, key: &str) -> Option<(Vec<Value>, Option<usize>)> {
    let is_empty = matches!(body, None | Some(Value::Null))
        || body.and_then(Value::as_str).is_some_and(str::is_empty);
    if status == 204 || is_empty {
        return Some((Vec::new(), Some(0)));
    }
    let body = object(body);
    let mut lower = key.to_string();
    if let Some(letter) = lower.get_mut(..1) {
        letter.make_ascii_lowercase();
    }
    let items = body
        .get(key)
        .filter(|items| !items.is_null())
        .or_else(|| body.get(&lower))?
        .as_array()?
        .clone();
    let total = number(body.get("Total").or_else(|| body.get("total")))
        .filter(|total| *total >= 0.0)
        .map(|total| total as usize);
    Some((items, total))
}

/// `readAllPages`: the items, and whether there were more.
async fn read_pages(
    api: &mut Api,
    path: &str,
    key: &str,
    step: &str,
    max_pages: usize,
    may_be_cut_short: bool,
) -> Result<(Vec<Value>, bool), Stop> {
    let mut items: Vec<Value> = Vec::new();
    let mut total: Option<usize> = None;
    for page in 0..max_pages {
        let (page, size) = (page.to_string(), PAGE_SIZE.to_string());
        let query = [("page", page.as_str()), ("pagesize", size.as_str())];
        let answer = match api.get(path, &query, step).await {
            Ok(answer) => answer,
            Err(Stop::BudgetSpent) if may_be_cut_short => return Ok((items, true)),
            Err(stop) => return Err(stop),
        };
        let Some((read, said)) = read_page(answer.status, answer.json.as_ref(), key) else {
            return Err(Failure {
                status: Some(answer.status),
                ..Failure::new(
                    FailureKind::Other,
                    format!(
                        "Workspace ONE answered the {step} with something that is not a list (HTTP {}).",
                        answer.status
                    ),
                )
            }
            .into());
        };
        total = total.or(said);
        let is_last = read.len() < PAGE_SIZE;
        items.extend(read);
        let is_short_of_total = total.is_some_and(|total| items.len() < total);
        if is_last || total.is_some_and(|total| items.len() >= total) {
            return Ok((items, is_short_of_total));
        }
    }
    Ok((items, true))
}

/// `WorkspaceOneConnector.testConnection`: reads the first page of enrolled devices and counts
/// importable devices when the whole list fits on that page.
pub(crate) async fn probe_connection(api: &mut Api) -> Result<Option<u64>, Stop> {
    let page_size = PAGE_SIZE.to_string();
    let answer = api
        .get(
            "/mdm/devices/search",
            &[("page", "0"), ("pagesize", page_size.as_str())],
            "device list request",
        )
        .await?;
    let Some((items, total)) = read_page(answer.status, answer.json.as_ref(), "Devices") else {
        return Err(Failure {
            status: Some(answer.status),
            ..Failure::new(
                FailureKind::Other,
                format!(
                    "Workspace ONE answered the device list request with something that is not a list (HTTP {}).",
                    answer.status
                ),
            )
        }
        .into());
    };
    let is_whole_list = items.len() < PAGE_SIZE || total.is_some_and(|total| items.len() >= total);
    let device_count = is_whole_list.then(|| {
        items
            .iter()
            .filter(|item| parse_device(item).is_some())
            .count() as u64
    });
    Ok(device_count)
}

/// `WorkspaceOneSession.readFleet`.
pub async fn read_fleet(api: &mut Api) -> Result<FleetRead, Stop> {
    let (items, is_truncated) = read_pages(
        api,
        "/mdm/devices/search",
        "Devices",
        "device list request",
        MAX_DEVICE_PAGES,
        true,
    )
    .await?;
    let mut fleet = fleet_of(&items, is_truncated, Utc::now());
    fleet.enterprise_id = api.tenant().to_string();
    Ok(fleet)
}

fn fleet_of(items: &[Value], is_truncated: bool, listed_at: DateTime<Utc>) -> FleetRead {
    let mut fleet = FleetRead {
        is_device_list_complete: !is_truncated,
        is_group_list_complete: !is_truncated,
        check_in_window_end: (!is_truncated).then_some(listed_at),
        ..FleetRead::default()
    };
    let mut seen = HashSet::new();
    let mut groups = HashSet::new();
    for item in items {
        let Some((device, last_seen)) = parse_device(item) else {
            continue;
        };
        if !seen.insert(device.id.clone()) {
            continue;
        }
        if let Some(at) = last_seen {
            fleet.check_ins.push(ProviderCheckIn {
                device_id: device.id.clone(),
                at: at.min(listed_at),
            });
        }
        let (id, name) = read_group(object(Some(item)));
        if !id.is_empty() && !name.is_empty() && groups.insert(id.clone()) {
            fleet.groups.push(ProviderGroup {
                id,
                path: name.clone(),
                name,
            });
        }
        fleet.devices.push(device);
    }
    if is_truncated {
        fleet.warnings.push(CUT_SHORT_WARNING.to_string());
    }
    fleet
}

/// `WorkspaceOneSession.readApps`: a kind of device whose apps are not told has none.
pub async fn read_apps(api: &mut Api, device_id: &str) -> Result<Vec<ProviderApp>, Stop> {
    let path = format!("/mdm/devices/{}/apps", encode(device_id));
    let pages = read_pages(
        api,
        &path,
        "DeviceApps",
        "app list request",
        MAX_APP_PAGES,
        false,
    )
    .await;
    let items = match pages {
        Ok((items, _)) => items,
        Err(Stop::Failed(failure)) if failure.status == Some(501) => return Ok(Vec::new()),
        Err(stop) => return Err(stop),
    };
    let mut seen = HashSet::new();
    Ok(items
        .iter()
        .filter_map(parse_app)
        .filter(|app| seen.insert(app.package_name.clone()))
        .collect())
}

/// A device's organization group: its number, or its name where it has none, and its name.
fn read_group(raw: &Map<String, Value>) -> (String, String) {
    let group = object(raw.get("LocationGroupId"));
    let name = first([
        short(raw.get("LocationGroupName")),
        short(group.get("Name")),
    ]);
    let id = number(object(group.get("Id")).get("Value"))
        .filter(|id| *id > 0.0)
        .map(|id| format!("{id}"))
        .unwrap_or_else(|| name.clone());
    (id, name)
}

/// `readWorkspaceOneBatteryLevel`: `85%`, 85 or `0.85`.
fn read_battery(value: Option<&Value>) -> Option<i32> {
    let said = short(value);
    let (level, is_percent) = match said.strip_suffix('%') {
        Some(level) => (level.trim(), true),
        None => (said.as_str(), false),
    };
    let number: f64 = level
        .parse()
        .ok()
        .filter(|level: &f64| level.is_finite() && *level >= 0.0)?;
    let percent = if !is_percent && number <= 1.0 && level.contains('.') {
        number * 100.0
    } else {
        number
    };
    (percent <= 100.0).then(|| whole(percent)).flatten()
}

/// `memoryInGigabytes`.
fn memory_in_gigabytes(value: Option<&Value>) -> String {
    let memory = object(value);
    let per_gigabyte = match compact(memory.get("MemoryUnit")).as_str() {
        "gb" => 1.0,
        "mb" => 1024.0,
        "kb" => 1_048_576.0,
        _ => return String::new(),
    };
    gigabytes(number(memory.get("MemorySize")).map(|size| size / per_gigabyte))
}

/// `parseWorkspaceOneDevice`: an enrolled device and when it was last seen.
fn parse_device(value: &Value) -> Option<(ProviderDevice, Option<DateTime<Utc>>)> {
    let raw = object(Some(value));
    let id = number(object(raw.get("Id")).get("Value"))
        .filter(|id| *id > 0.0 && id.fract() == 0.0)
        .map(|id| format!("{id}"))?;
    if !matches!(
        compact(raw.get("EnrollmentStatus")).as_str(),
        "" | "enrolled"
    ) {
        return None;
    }
    let model = short(raw.get("Model"));
    let platform = match Platform::from_name(raw.get("Platform")) {
        Platform::Ios if model.to_lowercase().starts_with("ipad") => Platform::IpadOs,
        platform => platform,
    };
    let ownership = short(raw.get("Ownership"));
    let ownership = match ownership.to_lowercase().as_str() {
        "c" => "Corporate - Dedicated".to_string(),
        "e" => "Employee Owned".to_string(),
        "s" => "Corporate - Shared".to_string(),
        _ => ownership,
    };
    let capacity = number(raw.get("DeviceCapacity"));
    let available = number(raw.get("AvailableDeviceCapacity"));
    let mut details = Details::default();
    details.text("operatingSystem", short(raw.get("Platform")));
    details.text("complianceState", short(raw.get("ComplianceStatus")));
    details.text("enrollmentStatus", short(raw.get("EnrollmentStatus")));
    details.text("ownership", ownership);
    details.flag("isCompromised", raw.get("CompromisedStatus"));
    details.flag("isSupervised", raw.get("IsSupervised"));
    details.text("assetNumber", short(raw.get("AssetNumber")));
    details.text("deviceUuid", short(raw.get("Uuid")));
    details.text("totalStorage", gigabytes(capacity));
    details.text("freeStorage", gigabytes(available));
    details.text(
        "totalRam",
        memory_in_gigabytes(raw.get("TotalPhysicalMemoryInfo")),
    );
    if details.has("totalStorage") || details.has("totalRam") {
        details.text("memoryUnits", "GB".to_string());
    }
    details.storage(
        capacity.map(|size| size * 1e9),
        available.map(|size| size * 1e9),
    );
    // Off its charger is only told of devices that are not Apple's: theirs always say so.
    details.charging(match number(raw.get("AcLineStatus")) {
        Some(1.0) => Some(true),
        Some(0.0) if !platform.is_apple() => Some(false),
        _ => None,
    });
    let mut ip_addresses: Vec<String> = Vec::new();
    let mut network_mac = String::new();
    let networks = raw.get("DeviceNetworkInfo").and_then(Value::as_array);
    for network in networks
        .into_iter()
        .flatten()
        .map(|info| object(Some(info)))
    {
        let address = short(network.get("IPAddress"));
        if !address.is_empty()
            && ip_addresses.len() < MAX_IP_ADDRESSES
            && !ip_addresses.contains(&address)
        {
            ip_addresses.push(address);
        }
        if network_mac.is_empty() {
            network_mac = mac(network.get("MACAddress"));
        }
    }
    let (group_id, _) = read_group(raw);
    let device = ProviderDevice {
        platform,
        name: short(raw.get("DeviceReportedName")),
        serial_number: short(raw.get("SerialNumber")),
        imei: short(raw.get("Imei")),
        manufacturer: short(raw.get("OEMInfo")),
        model,
        os_version: short(raw.get("OperatingSystem")),
        build_number: short(raw.get("OSBuildVersion")),
        security_patch_level: real_date(raw.get("SecurityPatchDate"))
            .filter(|_| platform == Platform::Android)
            .map(|at| at.format("%Y-%m-%d").to_string())
            .unwrap_or_default(),
        group_id,
        battery_level: read_battery(raw.get("BatteryLevel")),
        ip_addresses,
        mac_address: first([mac(raw.get("MacAddress")), network_mac]),
        provisioned_at: real_date(raw.get("LastEnrolledOn")),
        details: details.into_map(),
        id,
        ..ProviderDevice::default()
    };
    Some((device, real_date(raw.get("LastSeen"))))
}

/// `parseWorkspaceOneApp`: one that is on the device.
fn parse_app(value: &Value) -> Option<ProviderApp> {
    let app = object(Some(value));
    if matches!(
        compact(app.get("Status")).as_str(),
        "pendinginstall" | "removed"
    ) {
        return None;
    }
    let package_name = first([
        text(app.get("ApplicationIdentifier"), LONG_TEXT),
        text(app.get("ApplicationName"), LONG_TEXT),
    ]);
    (!package_name.is_empty()).then(|| ProviderApp {
        package_name,
        app_name: short(app.get("ApplicationName")),
        version_name: first([short(app.get("Version")), short(app.get("AppVersion"))]),
        version_code: short(app.get("BuildVersion")),
        state: short(app.get("Status")),
        is_kiosk_app: false,
        is_managed_by_service: app.get("IsManaged").and_then(Value::as_bool) == Some(true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_management::api::{Api, Budget};
    use crate::device_management::device::{clean, date, Provider};
    use crate::device_management::settings::{Credentials, Settings};
    use crate::device_management::transport::{Answer, Request, Transport, Unsent};
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::time::Duration;

    #[derive(Debug)]
    struct StubTransport(Mutex<VecDeque<Result<Answer, Unsent>>>);

    #[async_trait]
    impl Transport for StubTransport {
        async fn check_allowed(&self, _request: &Request) -> Result<(), Unsent> {
            Ok(())
        }
        async fn send(&self, _request: Request) -> Result<Answer, Unsent> {
            self.0
                .lock()
                .pop_front()
                .unwrap_or_else(|| Ok(Answer::new(200, "{}".to_string())))
        }
    }

    fn ws1_api(answers: Vec<Answer>) -> Result<Api, String> {
        let transport = Arc::new(StubTransport(Mutex::new(
            answers.into_iter().map(Ok).collect(),
        )));
        Api::new(
            Settings {
                provider: Provider::WorkspaceOne,
                tenant: "as123.awmdm.com".to_string(),
                credentials: Credentials::WorkspaceOneBasic {
                    username: "svc".to_string(),
                    password: "secret-password".to_string(),
                    api_key: "tenant-api-key".to_string(),
                },
            },
            transport,
            Budget {
                max_requests: 20,
                max_duration: Duration::from_secs(10),
                longest_pause: Duration::from_millis(1),
            },
        )
        .map_err(|e| format!("{e:?}"))
    }

    #[tokio::test]
    async fn ws1_probe_read_fleet_and_read_apps_cover_pagination_and_errors() -> Result<(), String>
    {
        let mut api = ws1_api(vec![
            Answer::new(
                200,
                json!({
                    "Devices": [
                        {"Id": {"Value": 42}, "EnrollmentStatus": "Enrolled", "Platform": "Android", "DeviceFriendlyName": "POS 1", "LastSeen": "2026-11-16T10:00:00Z", "LocationGroupId": {"Id": {"Value": 7}, "Name": "Retail"}}
                    ],
                    "Total": 1
                })
                .to_string(),
            ),
            Answer::new(
                200,
                json!({
                    "Devices": [
                        {"Id": {"Value": 42}, "EnrollmentStatus": "Enrolled", "Platform": "AppleOsX", "DeviceFriendlyName": "Mac 1", "TotalPhysicalMemoryInfo": {"MemorySize": 16, "MemoryUnit": "GB"}}
                    ],
                    "Total": 1
                })
                .to_string(),
            ),
            Answer::new(
                200,
                json!({
                    "DeviceApps": [
                        {"ApplicationIdentifier": "com.acme.pos", "ApplicationName": "Acme POS", "InstalledVersion": "2.1", "Status": "Installed", "IsManaged": true},
                        {"ApplicationIdentifier": "com.acme.pos", "ApplicationName": "Acme POS", "InstalledVersion": "2.1", "Status": "Installed"}
                    ],
                    "Total": 2
                })
                .to_string(),
            ),
            Answer::new(501, r#"{"message":"not supported"}"#.to_string()),
        ])?;
        assert_eq!(probe_connection(&mut api).await.ok(), Some(Some(1)));
        let fleet = read_fleet(&mut api).await.ok().unwrap_or_default();
        assert_eq!(fleet.devices.len(), 1);
        assert_eq!(fleet.enterprise_id, "as123.awmdm.com");
        let apps = read_apps(&mut api, "42").await.ok().unwrap_or_default();
        assert_eq!(apps.len(), 1);
        assert!(apps[0].is_managed_by_service);
        let no_apps = read_apps(&mut api, "43").await.ok().unwrap_or_default();
        assert!(no_apps.is_empty());

        let mut bad_api = ws1_api(vec![Answer::new(
            200,
            json!({"Message": "oops"}).to_string(),
        )])?;
        assert!(probe_connection(&mut bad_api).await.is_err());
        Ok(())
    }

    #[test]
    fn an_enrolled_device_is_read_with_its_group_and_when_it_was_seen() {
        let now = DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default();
        let fleet = fleet_of(
            &[
                json!({
                    "Id": { "Value": 12 }, "EnrollmentStatus": "Enrolled", "Platform": "Android",
                    "DeviceReportedName": "Scanner 4", "Ownership": "C",
                    "LastSeen": "2025-12-17T09:59:00.123", "SecurityPatchDate": "2025-11-05T00:00:00",
                    "LocationGroupId": { "Id": { "Value": 570 }, "Name": "Warehouse" },
                    "DeviceCapacity": 64, "AvailableDeviceCapacity": 10.5,
                    "TotalPhysicalMemoryInfo": { "MemorySize": 4096, "MemoryUnit": "MB" },
                    "BatteryLevel": "85%", "AcLineStatus": 0,
                    "DeviceNetworkInfo": [
                        { "IPAddress": "10.0.0.4", "MACAddress": "AA:BB:CC:00:00:04" }
                    ]
                }),
                json!({ "Id": { "Value": 13 }, "EnrollmentStatus": "Unenrolled" }),
                json!({ "Id": { "Value": 0 } }),
            ],
            false,
            now,
        );
        assert_eq!(fleet.devices.len(), 1);
        let device = fleet.devices.first().cloned().unwrap_or_default();
        assert_eq!(
            (device.id.as_str(), device.group_id.as_str()),
            ("12", "570")
        );
        assert_eq!(device.security_patch_level, "2025-11-05");
        assert_eq!(device.battery_level, Some(85));
        assert_eq!(device.mac_address, "aa:bb:cc:00:00:04");
        assert_eq!(device.details["ownership"], "Corporate - Dedicated");
        assert_eq!(device.details["totalRam"], "4");
        assert_eq!(device.details["isCharging"], false);
        assert_eq!(device.details["storageFreeBytes"], 10_500_000_000_i64);
        assert_eq!(
            fleet.groups.first().map(|group| group.name.as_str()),
            Some("Warehouse")
        );
        assert_eq!(fleet.check_ins.len(), 1);
        assert_eq!(
            date(Some(&json!("2025-12-17"))).map(|at| at.timestamp()),
            Some(1_765_929_600)
        );
    }

    #[test]
    fn a_battery_is_read_however_it_is_written() {
        let battery = |value: Value| read_battery(Some(&value));
        assert_eq!(battery(json!("0.85")), Some(85));
        assert_eq!(battery(json!(85)), Some(85));
        assert_eq!(battery(json!("1%")), Some(1));
        assert_eq!(battery(json!("1")), Some(1));
        assert_eq!(battery(json!("-1")), None);
        assert_eq!(battery(json!("150")), None);
        assert_eq!(battery(json!("unknown")), None);
    }

    #[test]
    fn a_page_says_what_it_holds() {
        let page = |status, body: Value| read_page(status, Some(&body), "Devices");
        assert_eq!(page(204, Value::Null), Some((Vec::new(), Some(0))));
        assert_eq!(
            page(200, json!({ "devices": [1, 2], "Total": 9 }))
                .map(|(items, total)| (items.len(), total)),
            Some((2, Some(9)))
        );
        assert_eq!(page(200, json!({ "Message": "no" })), None);
        assert!(
            parse_app(&json!({ "ApplicationName": "Maps", "Status": "Pending Install" })).is_none()
        );
        assert_eq!(clean(" x ", 5), "x");
    }
}
