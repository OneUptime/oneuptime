//! Esper's fleet (Node's `Esper/EsperConnector` and `EsperParsers`): the devices of the API
//! key's enterprise with their groups, when each Android device last sent a heartbeat and
//! Apple's last synced, and the apps on a device.

use super::api::{Api, Failure, Stop};
use super::device::{
    clean, date, first, gigabytes_of, mac, number, object, short, text, whole, Details, FleetRead,
    Platform, ProviderApp, ProviderCheckIn, ProviderDevice, ProviderGroup, CUT_SHORT_WARNING,
    LONG_TEXT, MAX_IP_ADDRESSES,
};
use crate::cloud_savings::cloud::FailureKind;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

const MAX_DEVICE_PAGES: usize = 200;
const MAX_GROUP_PAGES: usize = 50;
const MAX_CHECK_IN_PAGES: usize = 200;
const MAX_APP_PAGES: usize = 20;
/// The platforms imported (`ESPER_IMPORTED_PLATFORMS`).
const PLATFORMS: &str = "ANDROID,APPLE";

/// A list and its following pages (`EsperList`).
#[derive(Debug, Default)]
struct List {
    items: Vec<Value>,
    is_truncated: bool,
    is_budget_spent: bool,
}

/// `unwrapContent`: Esper's v2 API answers in `content`.
fn content(body: Option<&Value>) -> Option<&Value> {
    let inner = body.and_then(|body| body.as_object()?.get("content"));
    inner
        .filter(|content| content.is_object() || content.is_array())
        .or(body)
}

/// `getAll`. A list cut short by the run's limit is what was read of it, where
/// `may_be_cut_short`.
async fn read_list(
    api: &mut Api,
    path: &str,
    query: &[(&str, &str)],
    step: &str,
    max_pages: usize,
    may_be_cut_short: bool,
) -> Result<List, Stop> {
    let mut list = List::default();
    let mut url = Some(api.url_of(path, query));
    let mut pages = 0;
    while let Some(address) = url.take() {
        if pages >= max_pages {
            list.is_truncated = true;
            break;
        }
        let answer = match api.get_url(address, step).await {
            Ok(answer) => answer,
            Err(Stop::BudgetSpent) if may_be_cut_short => {
                list.is_truncated = true;
                list.is_budget_spent = true;
                break;
            }
            Err(stop) => return Err(stop),
        };
        pages += 1;
        let body = content(answer.json.as_ref());
        let results = match body {
            Some(Value::Array(items)) => Some(items),
            body => body
                .and_then(|body| body.get("results"))
                .and_then(Value::as_array),
        };
        let Some(results) = results else {
            return Err(Failure {
                status: Some(answer.status),
                ..Failure::new(
                    FailureKind::Other,
                    format!(
                        "Esper answered the {step} with something that is not a list (HTTP {}).",
                        answer.status
                    ),
                )
            }
            .into());
        };
        list.items.extend(results.iter().cloned());
        let next = body
            .and_then(|body| body.get("next"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|next| !next.is_empty() && !results.is_empty());
        if let Some(next) = next {
            url = Some(api.next_page(next, step)?);
        }
    }
    Ok(list)
}

/// `isEsperId`: an id that goes into an address.
pub fn is_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

/// `toEsperTime`: to the second.
fn esper_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// `EsperConnector.testConnection`: verifies the API key's enterprise and reads the first page
/// of devices to report the importable device count and role.
pub(crate) async fn probe_connection(api: &mut Api) -> Result<(Option<u64>, Option<String>), Stop> {
    let user = api.get("/user_info/", &[], "user info request").await?;
    let profile = object(object(content(user.json.as_ref())).get("profile"));
    let enterprise_id = short(profile.get("enterprise"));
    if !is_id(&enterprise_id) {
        return Err(Failure {
            status: Some(user.status),
            ..Failure::new(
                FailureKind::Other,
                "Esper answered, but did not say which enterprise the API key's user belongs to.",
            )
        }
        .into());
    }
    let role = clean(short(profile.get("role")).as_str(), LONG_TEXT);

    let devices = api
        .get(
            "/v2/devices/",
            &[("platform", PLATFORMS), ("limit", "1")],
            "device list request",
        )
        .await?;
    let body = object(content(devices.json.as_ref()));
    let device_count = number(body.get("count"))
        .filter(|count| *count >= 0.0)
        .map(|count| count.floor() as u64)
        .or_else(|| {
            body.get("results")
                .and_then(Value::as_array)
                .map(|items| items.len() as u64)
        });
    Ok((device_count, (!role.is_empty()).then_some(role)))
}

/// `EsperSession.readFleet`.
pub async fn read_fleet(api: &mut Api, check_in_since: DateTime<Utc>) -> Result<FleetRead, Stop> {
    let user = api.get("/user_info/", &[], "user info request").await?;
    let profile = object(object(content(user.json.as_ref())).get("profile"));
    let enterprise_id = short(profile.get("enterprise"));
    if !is_id(&enterprise_id) {
        return Err(Failure {
            status: Some(user.status),
            ..Failure::new(
                FailureKind::Other,
                "Esper answered, but did not say which enterprise the API key's user belongs to.",
            )
        }
        .into());
    }
    let list = read_list(
        api,
        "/v2/devices/",
        &[
            ("platform", PLATFORMS),
            ("limit", "1000"),
            ("ordering", "created_at"),
        ],
        "device list request",
        MAX_DEVICE_PAGES,
        true,
    )
    .await?;
    let listed_at = Utc::now();
    let mut fleet = FleetRead {
        role: short(profile.get("role")),
        is_device_list_complete: !list.is_truncated,
        ..FleetRead::default()
    };
    let mut seen = HashSet::new();
    let mut apple_check_ins = Vec::new();
    for item in &list.items {
        let Some(device) = parse_device(item) else {
            continue;
        };
        if !seen.insert(device.id.clone()) {
            continue;
        }
        // Apple's devices send no heartbeats: the list says when they last synced.
        if device.platform != Platform::Android {
            if let Some(at) = date(object(Some(item)).get("last_seen")) {
                apple_check_ins.push(ProviderCheckIn {
                    device_id: device.id.clone(),
                    at: at.min(listed_at),
                });
            }
        }
        fleet.devices.push(device);
    }
    if list.is_truncated {
        fleet.warnings.push(CUT_SHORT_WARNING.to_string());
    }
    if !list.is_budget_spent {
        let groups = read_list(
            api,
            &format!("/enterprise/{enterprise_id}/devicegroup/"),
            &[("limit", "100")],
            "group list request",
            MAX_GROUP_PAGES,
            true,
        )
        .await?;
        fleet.is_group_list_complete = !groups.is_truncated;
        fleet.groups = groups.items.iter().filter_map(parse_group).collect();
    }
    let now = Utc::now();
    if !list.is_budget_spent && api.has_budget_for(1) {
        let since = if check_in_since < now {
            check_in_since
        } else {
            now - Duration::minutes(1)
        };
        let heartbeats = read_list(
            api,
            "/v2/heartbeat/",
            &[
                ("last_seen_gt", &esper_time(since)),
                ("last_seen_lt", &esper_time(now)),
                ("platform", "ANDROID"),
                ("limit", "500"),
            ],
            "check-in list request",
            MAX_CHECK_IN_PAGES,
            true,
        )
        .await?;
        fleet.check_ins = newest_check_ins(&heartbeats.items, now);
        if !heartbeats.is_truncated {
            fleet.check_in_window_end = Some(now);
        }
    }
    fleet.check_ins.extend(apple_check_ins);
    fleet.enterprise_id = enterprise_id;
    Ok(fleet)
}

/// `EsperSession.readCheckIn`: when one device last sent a heartbeat, or never.
pub async fn read_check_in(api: &mut Api, device_id: &str) -> Result<Option<DateTime<Utc>>, Stop> {
    if !is_id(device_id) {
        return Ok(None);
    }
    let path = format!("/device/v0/heartbeat/{device_id}/");
    match api.get(&path, &[], "check-in request").await {
        Ok(answer) => {
            let heartbeat = object(content(answer.json.as_ref()));
            Ok(date(heartbeat.get("timestamp")).map(|at| at.min(Utc::now())))
        }
        Err(Stop::Failed(failure)) if failure.status == Some(404) => Ok(None),
        Err(stop) => Err(stop),
    }
}

/// `EsperSession.readApps`.
pub async fn read_apps(
    api: &mut Api,
    enterprise_id: &str,
    device_id: &str,
) -> Result<Vec<ProviderApp>, Stop> {
    if !is_id(enterprise_id) || !is_id(device_id) {
        return Ok(Vec::new());
    }
    let list = read_list(
        api,
        &format!("/enterprise/{enterprise_id}/device/{device_id}/app/"),
        &[("limit", "250")],
        "app list request",
        MAX_APP_PAGES,
        false,
    )
    .await?;
    let mut seen = HashSet::new();
    Ok(list
        .items
        .iter()
        .filter_map(parse_app)
        .filter(|app| seen.insert(app.package_name.clone()))
        .collect())
}

/// `readEsperPlatform`: what an imported device runs; none for one that is not imported.
fn read_platform(device: &Map<String, Value>) -> Option<Platform> {
    let platform = device
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_uppercase();
    match platform.as_str() {
        "" | "ANDROID" => Some(Platform::Android),
        "APPLE" => Some(read_apple_platform(
            device.get("os"),
            object(device.get("hardware_info")).get("model"),
        )),
        _ => None,
    }
}

/// `readEsperApplePlatform`.
fn read_apple_platform(os: Option<&Value>, model: Option<&Value>) -> Platform {
    for name in [os, model] {
        let platform = Platform::from_name(name);
        if platform.is_apple() || matches!(platform, Platform::Windows | Platform::Linux) {
            return platform;
        }
        let said = name.and_then(Value::as_str).unwrap_or("").to_lowercase();
        if said.starts_with("ipad") {
            return Platform::IpadOs;
        }
        if said.starts_with("apple tv") {
            return Platform::TvOs;
        }
        if said.starts_with("mac") {
            return Platform::MacOs;
        }
    }
    Platform::Ios
}

/// `readEsperBatteryLevel`: in percent; Apple's may be a fraction.
fn read_battery(value: Option<&Value>, may_be_a_fraction: bool) -> Option<i32> {
    let level = number(value).filter(|level| (0.0..=100.0).contains(level))?;
    if may_be_a_fraction && level > 0.0 && level <= 1.0 {
        return whole(level * 100.0);
    }
    whole(level)
}

/// `readEsperAndroidStorage`: an Android device's storage and what is free of it, in bytes -
/// told in units that may be thousands or 1024s.
fn read_android_storage(
    info: &Map<String, Value>,
    stats: &Map<String, Value>,
) -> (Option<f64>, Option<f64>) {
    let mut unit = short(info.get("units")).to_lowercase();
    let prefix = short(info.get("internal_storage_binary_prefix")).to_lowercase();
    let is_binary_unit = |unit: &str| matches!(unit, "kib" | "mib" | "gib" | "tib");
    let is_binary = is_binary_unit(&unit) || is_binary_unit(&prefix) || prefix == "binary";
    if is_binary && !is_binary_unit(&unit) {
        unit = unit
            .chars()
            .next()
            .map(|letter| format!("{letter}ib"))
            .unwrap_or_default();
    }
    let unit_bytes = match unit.as_str() {
        "kb" => Some(1e3),
        "mb" => Some(1e6),
        "gb" => Some(1e9),
        "tb" => Some(1e12),
        "kib" => Some(1024f64),
        "mib" => Some(1024f64.powi(2)),
        "gib" => Some(1024f64.powi(3)),
        "tib" => Some(1024f64.powi(4)),
        _ => None,
    };
    let total = number(info.get("total_internal_storage"))
        .zip(unit_bytes)
        .map(|(total, bytes)| total * bytes);
    let free = number(stats.get("available_internal_storage"))
        .map(|megabytes| megabytes * if is_binary { 1024f64 * 1024.0 } else { 1e6 });
    (total, free)
}

/// `parseEsperDevice`.
fn parse_device(value: &Value) -> Option<ProviderDevice> {
    let device = object(Some(value));
    let id = short(device.get("id"));
    let platform = read_platform(device).filter(|_| !id.is_empty())?;
    let is_android = platform == Platform::Android;
    let part = |key: &str| object(device.get(key));
    let hardware = part("hardware_info");
    let software = part("software_info");
    let network = part("network_info");
    let network_stats = part("network_stats");
    let memory = part("memory_info");
    let memory_stats = part("memory_stats");
    let app_mode = part("app_mode_meta");
    let agent = object(software.get("esper_agent_info"));
    let wifi = object(network_stats.get("wifi_network_info"));

    let mut ip_addresses: Vec<String> = Vec::new();
    let said: Vec<String> = match network_stats.get("ip_address") {
        Some(Value::Array(addresses)) => addresses
            .iter()
            .map(|address| text(Some(address), 64))
            .collect(),
        Some(Value::String(addresses)) => addresses
            .split(',')
            .map(|address| clean(address, 64))
            .collect(),
        _ => Vec::new(),
    };
    for address in said {
        if !address.is_empty() && !ip_addresses.contains(&address) {
            ip_addresses.push(address);
        }
    }
    ip_addresses.truncate(MAX_IP_ADDRESSES);

    let wifi_mac = mac(network.get("wifi_mac_address"));
    let ethernet_mac = mac(network.get("ethernet_mac_address"));
    let mut details = Details::default();
    for (key, value) in [
        ("hardware", hardware.get("hardware")),
        ("modelNumber", hardware.get("model_number")),
        ("basebandVersion", hardware.get("device_baseband_version")),
        ("bootloaderVersion", software.get("bootloader_version")),
        ("kernelVersion", software.get("device_kernel_version")),
        ("dpcVersion", device.get("dpc_version")),
        ("imei2", network.get("imei2")),
        ("networkType", network.get("network_type")),
        (
            "activeConnection",
            network_stats.get("current_active_connection"),
        ),
        ("wifiSsid", wifi.get("wifi_ssid")),
        ("operatingSystem", device.get("os")),
        ("kioskAppId", app_mode.get("app_id")),
        ("timezone", device.get("timezone_string")),
    ] {
        details.said(key, value);
    }
    details.said("agentVersionCode", agent.get("version_code"));
    details.text("ethernetMacAddress", ethernet_mac.clone());
    details.text("wifiMacAddress", wifi_mac.clone());
    details.number(
        "wifiSignalStrength",
        number(wifi.get("wifi_signal_strength")),
    );
    let total_stats = number(memory_stats.get("total_internal_storage"));
    let free_stats = number(memory_stats.get("available_internal_storage"));
    if is_android {
        details.said("totalRam", memory.get("total_ram"));
        details.said("totalStorage", memory.get("total_internal_storage"));
        details.said("memoryUnits", memory.get("units"));
        details.number("availableRam", number(memory_stats.get("available_ram")));
        details.number("availableStorage", free_stats);
        let (total, free) = read_android_storage(memory, memory_stats);
        details.storage(total, free);
    } else {
        let total_ram = first([
            short(memory.get("total_ram")),
            gigabytes_of(number(memory_stats.get("total_memory"))),
        ]);
        let total_storage = first([
            short(memory.get("total_internal_storage")),
            gigabytes_of(total_stats),
        ]);
        let is_sized = !total_ram.is_empty() || !total_storage.is_empty();
        details.text("totalRam", total_ram);
        details.text("totalStorage", total_storage);
        details.text(
            "memoryUnits",
            first([
                short(memory.get("units")),
                if is_sized { "GB" } else { "" }.to_string(),
            ]),
        );
        details.number(
            "availableRamBytes",
            number(memory_stats.get("available_ram")),
        );
        details.number("availableStorageBytes", free_stats);
        details.storage(total_stats, free_stats);
        details.said("udid", device.get("udid"));
        details.flag("isSupervised", device.get("is_supervised"));
        details.said("deviceSource", device.get("device_source"));
    }
    let of_android = |texts: [String; 2]| {
        if is_android {
            first(texts)
        } else {
            String::new()
        }
    };
    let manufacturer = short(hardware.get("manufacturer"));
    Some(ProviderDevice {
        platform,
        name: short(device.get("name")),
        alias: short(
            device
                .get("alias")
                .filter(|alias| !alias.is_null())
                .or_else(|| device.get("alias_name")),
        ),
        serial_number: first([short(device.get("serial")), short(hardware.get("serial"))]),
        imei: short(network.get("imei1")),
        manufacturer: if manufacturer.is_empty() && !is_android {
            "Apple".to_string()
        } else {
            manufacturer
        },
        brand: short(hardware.get("brand")),
        model: first([
            short(hardware.get("model")),
            short(hardware.get("model_number")),
        ]),
        os_version: first([
            short(software.get("os_version")),
            short(device.get("os_version")),
        ]),
        build_number: short(software.get("os_build_number")),
        security_patch_level: of_android([
            short(software.get("security_path_level")),
            short(software.get("security_patch_level")),
        ]),
        agent_version: of_android([
            short(agent.get("version_name")),
            short(device.get("dpc_version")),
        ]),
        state: number(device.get("state")).and_then(whole),
        group_id: short(device.get("group_id")),
        is_kiosk_mode: app_mode.get("is_kiosk").and_then(Value::as_bool),
        battery_level: read_battery(
            object(device.get("battery_stats")).get("battery_level"),
            !is_android,
        ),
        ip_addresses,
        mac_address: first([wifi_mac, ethernet_mac]),
        provisioned_at: date(device.get("provisioned_on")),
        details: details.into_map(),
        id,
    })
}

/// `parseEsperGroup`.
fn parse_group(value: &Value) -> Option<ProviderGroup> {
    let group = object(Some(value));
    let id = short(group.get("id"));
    let name = short(group.get("name"));
    (!id.is_empty()).then(|| ProviderGroup {
        id,
        path: first([text(group.get("path"), LONG_TEXT), name.clone()]),
        name,
    })
}

/// `newestCheckIns`: each device's newest heartbeat, none yet to come.
fn newest_check_ins(values: &[Value], now: DateTime<Utc>) -> Vec<ProviderCheckIn> {
    let mut newest: Vec<ProviderCheckIn> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for heartbeat in values.iter().map(|value| object(Some(value))) {
        let device_id = short(heartbeat.get("device_id"));
        let Some(at) = date(heartbeat.get("timestamp")).filter(|_| !device_id.is_empty()) else {
            continue;
        };
        let at = at.min(now);
        match index
            .get(&device_id)
            .and_then(|index| newest.get_mut(*index))
        {
            Some(known) => known.at = known.at.max(at),
            None => {
                index.insert(device_id.clone(), newest.len());
                newest.push(ProviderCheckIn { device_id, at });
            }
        }
    }
    newest
}

/// `parseEsperApp`.
fn parse_app(value: &Value) -> Option<ProviderApp> {
    let app = object(Some(value));
    let package_name = text(app.get("package_name"), LONG_TEXT);
    let flag = |key: &str| app.get(key).and_then(Value::as_bool) == Some(true);
    (!package_name.is_empty()).then(|| ProviderApp {
        package_name,
        app_name: short(app.get("app_name")),
        version_name: short(app.get("version_name")),
        version_code: short(app.get("version_code")),
        state: short(app.get("state")),
        is_kiosk_app: flag("is_kiosk_app"),
        is_managed_by_service: flag("is_esper_controlled"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_management::api::{Api, Budget};
    use crate::device_management::device::{compact, iso, Provider};
    use crate::device_management::settings::{Credentials, Settings};
    use crate::device_management::transport::{Answer, Request, Transport, Unsent};
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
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

    fn esper_api(answers: Vec<Answer>) -> Result<Api, String> {
        let transport = Arc::new(StubTransport(Mutex::new(
            answers.into_iter().map(Ok).collect(),
        )));
        Api::new(
            Settings {
                provider: Provider::Esper,
                tenant: "acme".to_string(),
                credentials: Credentials::Esper {
                    api_key: "esper-secret".to_string(),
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
    async fn esper_probe_read_fleet_and_read_apps_cover_groups_check_ins_and_errors(
    ) -> Result<(), String> {
        let ent = "11111111-2222-3333-4444-555555555555";
        let dev = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let mut api = esper_api(vec![
            Answer::new(
                200,
                json!({"profile": {"enterprise": ent, "role": "Enterprise Admin"}}).to_string(),
            ),
            Answer::new(200, json!({"content": {"count": 7, "results": []}}).to_string()),
            // read_fleet: user_info, devices, groups, heartbeats
            Answer::new(
                200,
                json!({"profile": {"enterprise": ent, "role": "Enterprise Admin"}}).to_string(),
            ),
            Answer::new(
                200,
                json!({
                    "content": {
                        "results": [
                            {"id": dev, "platform": "ANDROID", "name": "Kiosk 1", "group_id": "g1"},
                            {"id": "bbbbbbbb-bbbb-cccc-dddd-eeeeeeeeeeee", "platform": "APPLE", "name": "iPad 1", "last_seen": "2026-11-16T09:00:00Z"}
                        ]
                    }
                })
                .to_string(),
            ),
            Answer::new(
                200,
                json!({"results": [{"id": "g1", "name": "Store 1", "path": "Root/Store 1"}]}).to_string(),
            ),
            Answer::new(
                200,
                json!({"results": [{"device_id": dev, "timestamp": "2026-11-16T10:00:00Z"}]}).to_string(),
            ),
            // read_apps
            Answer::new(
                200,
                json!({"results": [{"package_name": "com.acme.pos", "app_name": "POS", "version_name": "1.0", "state": "SHOW"}]}).to_string(),
            ),
        ])?;
        assert_eq!(
            probe_connection(&mut api).await.ok(),
            Some((Some(7), Some("Enterprise Admin".to_string())))
        );
        let since = DateTime::from_timestamp(1_794_820_000, 0).unwrap_or_default();
        let fleet = read_fleet(&mut api, since).await.ok().unwrap_or_default();
        assert_eq!(fleet.devices.len(), 2);
        assert_eq!(fleet.groups.len(), 1);
        assert_eq!(fleet.check_ins.len(), 2);
        let apps = read_apps(&mut api, ent, dev).await.ok().unwrap_or_default();
        assert_eq!(apps.len(), 1);

        // Missing enterprise id fails
        let mut bad_api = esper_api(vec![Answer::new(200, json!({"profile": {}}).to_string())])?;
        assert!(probe_connection(&mut bad_api).await.is_err());
        Ok(())
    }

    #[test]
    fn an_android_device_is_read_with_its_storage_in_bytes() {
        let device = parse_device(&json!({
            "id": "dev-1", "platform": "ANDROID", "name": "Kiosk 1", "alias": null,
            "alias_name": "Lobby", "serial": "", "state": 1, "group_id": "g-1",
            "hardware_info": { "serial": "SN1", "manufacturer": "Samsung", "model": "SM-T510" },
            "software_info": {
                "os_version": "13", "security_path_level": "2026-11-05",
                "esper_agent_info": { "version_name": "8.1", "version_code": 81 }
            },
            "network_info": { "imei1": "35", "wifi_mac_address": "02:00:00:00:00:00",
                              "ethernet_mac_address": "AA:BB:CC:00:00:01" },
            "network_stats": { "ip_address": "10.0.0.5, 10.0.0.5,10.0.0.6" },
            "memory_info": { "units": "GB", "total_internal_storage": 32,
                             "internal_storage_binary_prefix": "GiB" },
            "memory_stats": { "available_internal_storage": 1024 },
            "battery_stats": { "battery_level": 0.5 },
            "app_mode_meta": { "is_kiosk": true, "app_id": "com.kiosk" },
            "provisioned_on": "2026-01-02T03:04:05Z"
        }))
        .unwrap_or_default();
        assert_eq!(device.alias, "Lobby");
        assert_eq!(device.serial_number, "SN1");
        assert_eq!(device.mac_address, "aa:bb:cc:00:00:01");
        assert_eq!(device.ip_addresses, vec!["10.0.0.5", "10.0.0.6"]);
        assert_eq!(device.security_patch_level, "2026-11-05");
        assert_eq!(device.agent_version, "8.1");
        // An Android device's battery is in percent.
        assert_eq!(device.battery_level, Some(1));
        assert_eq!(device.is_kiosk_mode, Some(true));
        assert_eq!(device.details["storageTotalBytes"], 34_359_738_368_i64);
        assert_eq!(device.details["storageFreeBytes"], 1_073_741_824_i64);
        assert_eq!(device.details["agentVersionCode"], 81);
        assert_eq!(
            device.provisioned_at.map(iso).as_deref(),
            Some("2026-01-02T03:04:05.000Z")
        );
    }

    #[test]
    fn an_apple_device_is_read_with_what_esper_knows_of_it() {
        let device = parse_device(&json!({
            "id": "dev-2", "platform": "APPLE", "os": "iOS", "os_version": "18.1",
            "hardware_info": { "model": "iPad Pro" },
            "memory_stats": { "total_internal_storage": 64e9, "available_internal_storage": 32e9 },
            "battery_stats": { "battery_level": 0.5 },
            "is_supervised": true
        }))
        .unwrap_or_default();
        assert_eq!(device.platform, Platform::Ios);
        assert_eq!(device.manufacturer, "Apple");
        assert_eq!(device.battery_level, Some(50));
        assert_eq!(device.details["totalStorage"], "64");
        assert_eq!(device.details["memoryUnits"], "GB");
        assert_eq!(device.details["isSupervised"], true);
        let platform = |os: Value, model: Value| read_apple_platform(Some(&os), Some(&model));
        assert_eq!(platform(json!("iPadOS"), json!("")), Platform::IpadOs);
        assert_eq!(platform(json!(null), json!("iPad Air")), Platform::IpadOs);
        assert_eq!(platform(json!(null), json!("MacBook Pro")), Platform::MacOs);
        assert_eq!(platform(json!(null), json!("Apple TV 4K")), Platform::TvOs);
        // A device of another platform is not imported, nor one without an id.
        assert_eq!(
            parse_device(&json!({ "id": "x", "platform": "WINDOWS" })),
            None
        );
        assert_eq!(parse_device(&json!({ "platform": "ANDROID" })), None);
    }

    #[test]
    fn a_device_s_newest_heartbeat_counts_and_none_is_yet_to_come() {
        let now = date(Some(&json!("2026-12-17T10:00:00Z"))).unwrap_or_default();
        let heartbeat = |id: &str, at: &str| json!({ "device_id": id, "timestamp": at });
        let newest = newest_check_ins(
            &[
                heartbeat("a", "2026-12-17T09:00:00Z"),
                heartbeat("b", "2026-12-17T12:00:00Z"),
                heartbeat("a", "2026-12-17T09:30:00Z"),
                heartbeat("a", "2026-12-17T08:00:00Z"),
                heartbeat("", "2026-12-17T08:00:00Z"),
                heartbeat("c", "never"),
            ],
            now,
        );
        let newest: Vec<(&str, String)> = newest
            .iter()
            .map(|check_in| (check_in.device_id.as_str(), iso(check_in.at)))
            .collect();
        assert_eq!(
            newest,
            vec![
                ("a", "2026-12-17T09:30:00.000Z".to_string()),
                ("b", "2026-12-17T10:00:00.000Z".to_string())
            ]
        );
    }

    #[test]
    fn storage_is_told_in_the_units_esper_names() {
        let storage = |units: &str, prefix: &str| {
            let info = json!({ "units": units, "total_internal_storage": 2,
                               "internal_storage_binary_prefix": prefix });
            read_android_storage(object(Some(&info)), &Map::new()).0
        };
        assert_eq!(storage("GB", ""), Some(2e9));
        assert_eq!(storage("gib", ""), Some(2.0 * 1024f64.powi(3)));
        assert_eq!(storage("GB", "binary"), Some(2.0 * 1024f64.powi(3)));
        assert_eq!(storage("", ""), None);
        assert_eq!(storage("gallons", ""), None);
    }

    #[test]
    fn only_an_id_goes_into_an_address() {
        assert!(is_id("1a2b3c4d-0000-1111"));
        for wrong in ["", "short", "../../../../", "zzzzzzzzzz"] {
            assert!(!is_id(wrong), "{wrong}");
        }
        assert_eq!(compact(Some(&json!("In Progress"))), "inprogress");
    }

    #[tokio::test]
    async fn esper_read_list_probe_and_fleet_edge_paths_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Debug)]
        struct FakeEsper {
            mode: &'static str,
            calls: AtomicUsize,
        }
        #[async_trait]
        impl Transport for FakeEsper {
            async fn send(&self, request: Request) -> Result<Answer, Unsent> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let url = request.url.as_str();
                if self.mode == "bad_enterprise" {
                    return Ok(Answer::new(
                        200,
                        json!({"content": {"profile": {"enterprise": "bad"}}}).to_string(),
                    ));
                }
                if self.mode == "non_list" {
                    return Ok(Answer::new(
                        200,
                        json!({"content": {"not_results": true}}).to_string(),
                    ));
                }
                if self.mode == "paged" {
                    if n == 0 {
                        return Ok(Answer::new(
                            200,
                            json!({
                                "content": {
                                    "results": [{"id": "a"}],
                                    "next": "https://acme-api.esper.cloud/api/v2/devices/?page=2"
                                }
                            })
                            .to_string(),
                        ));
                    }
                    return Ok(Answer::new(
                        200,
                        json!({"content": {"results": [{"id": "b"}]}}).to_string(),
                    ));
                }
                if url.contains("/user_info/") {
                    return Ok(Answer::new(
                        200,
                        json!({"content": {"profile": {"enterprise": "1a2b3c4d-0000-1111", "role": "Admin"}}}).to_string(),
                    ));
                }
                if url.contains("/v2/devices/") {
                    return Ok(Answer::new(
                        200,
                        json!({
                            "content": {
                                "count": 1,
                                "results": [{
                                    "id": "11112222-3333-4444",
                                    "platform": "ANDROID",
                                    "device_name": "pos-1",
                                    "status": 1
                                }]
                            }
                        })
                        .to_string(),
                    ));
                }
                Ok(Answer::new(
                    200,
                    json!({"content": {"results": []}}).to_string(),
                ))
            }
        }

        let make_api = |mode: &'static str, max_requests: usize| -> Result<Api, String> {
            Api::new(
                Settings {
                    provider: Provider::Esper,
                    tenant: "acme".into(),
                    credentials: Credentials::Esper {
                        api_key: "esper-key".into(),
                    },
                },
                Arc::new(FakeEsper {
                    mode,
                    calls: AtomicUsize::new(0),
                }),
                Budget {
                    max_requests,
                    max_duration: Duration::from_secs(10),
                    longest_pause: Duration::from_millis(1),
                },
            )
            .map_err(|e| e.message)
        };

        // 1. max_pages == 1 truncates pagination; max_pages == 2 follows next page; BudgetSpent with may_be_cut_short
        let mut api_trunc = make_api("paged", 10)?;
        let list_trunc = read_list(&mut api_trunc, "/v2/devices/", &[], "devices", 1, true)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(list_trunc.is_truncated);
        assert_eq!(list_trunc.items.len(), 1);

        let mut api_full = make_api("paged", 10)?;
        let list_full = read_list(&mut api_full, "/v2/devices/", &[], "devices", 5, false)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!list_full.is_truncated);
        assert_eq!(list_full.items.len(), 2);

        let mut api_budget = make_api("paged", 1)?;
        let list_cut = read_list(&mut api_budget, "/v2/devices/", &[], "devices", 5, true)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(list_cut.is_budget_spent);
        assert!(list_cut.is_truncated);

        // 2. Non-list response returns Failure
        let mut api_bad_list = make_api("non_list", 5)?;
        assert!(
            read_list(&mut api_bad_list, "/v2/devices/", &[], "devices", 5, false)
                .await
                .is_err()
        );

        // 3. probe_connection & read_fleet bad enterprise ID errors + valid probe & fleet read
        let mut api_bad_ent = make_api("bad_enterprise", 5)?;
        assert!(probe_connection(&mut api_bad_ent).await.is_err());
        let mut api_bad_ent2 = make_api("bad_enterprise", 5)?;
        assert!(read_fleet(&mut api_bad_ent2, Utc::now()).await.is_err());

        let mut api_ok = make_api("ok", 20)?;
        let (count, role) = probe_connection(&mut api_ok)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(count, Some(1));
        assert_eq!(role.as_deref(), Some("Admin"));

        let mut api_fleet = make_api("ok", 20)?;
        let fleet = read_fleet(&mut api_fleet, Utc::now())
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(fleet.devices.len(), 1);
        Ok(())
    }
}
