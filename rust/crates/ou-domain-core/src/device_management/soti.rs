//! SOTI MobiControl's fleet (Node's `Soti/SotiConnector` and `SotiParsers`): the devices the
//! signed-in user may see with the groups they are in, when each last connected, and the apps
//! installed on one.

use super::api::{Api, Failure, Stop};
use super::device::{
    compact, first, gigabytes_of, mac, number, object, real_date, short, state, text, whole,
    Details, FleetRead, Platform, ProviderApp, ProviderCheckIn, ProviderDevice, ProviderGroup,
    CUT_SHORT_WARNING, LONG_TEXT,
};
use crate::cloud_savings::cloud::FailureKind;
use crate::network_controller::meraki::encode;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::collections::HashSet;

const PAGE_SIZE: usize = 500;
const MAX_DEVICE_PAGES: usize = 200;
const MAX_APP_PAGES: usize = 20;
const SUMMARY_PATH: &str = "/devices/summary";

fn parse_managed_device_count(value: Option<&Value>) -> Option<u64> {
    let first = value?.as_array()?.first()?;
    let buckets = object(Some(first)).get("Buckets")?.as_array()?;
    let mut count: u64 = 0;
    for bucket in buckets {
        let row = object(Some(bucket));
        let Some(n) = number(row.get("Count")).filter(|n| *n > 0.0) else {
            continue;
        };
        let mode = compact(row.get("Value"));
        if matches!(mode.as_str(), "" | "active" | "disabled") {
            count += n.floor() as u64;
        }
    }
    Some(count)
}

/// `SotiConnector.testConnection`: reads one device to verify access and best-effort queries
/// `/devices/summary` for the managed device count.
pub(crate) async fn probe_connection(api: &mut Api) -> Result<Option<u64>, Stop> {
    let answer = api
        .get(
            "/devices",
            &[("skip", "0"), ("take", "1")],
            "device list request",
        )
        .await?;
    if answer.status != 204 && !matches!(answer.json, Some(Value::Array(_))) {
        return Err(Failure {
            status: Some(answer.status),
            ..Failure::new(
                FailureKind::Other,
                format!(
                    "MobiControl answered the device list request with something that is not a list (HTTP {}).",
                    answer.status
                ),
            )
        }
        .into());
    }
    let summary_request = serde_json::json!([{
        "DevicePropertyName": "Mode",
        "AggregationName": "Modes",
        "Size": 10
    }]);
    let device_count = api
        .post_json(SUMMARY_PATH, &summary_request, "device summary request")
        .await
        .ok()
        .and_then(|summary| parse_managed_device_count(summary.json.as_ref()));
    Ok(device_count)
}

/// The states of an app that is not on the device (`NOT_INSTALLED_APP_STATUSES`).
const NOT_INSTALLED: [&str; 13] = [
    "uninstalled",
    "managedbutuninstalled",
    "failed",
    "queued",
    "installing",
    "needsredemption",
    "redeeming",
    "prompting",
    "userrejected",
    "provisioning",
    "unprovisioned",
    "staged",
    "retryinginstallation",
];

/// `readAllPages`: the items, and whether there were more.
async fn read_pages(
    api: &mut Api,
    path: &str,
    step: &str,
    max_pages: usize,
    may_be_cut_short: bool,
) -> Result<(Vec<Value>, bool), Stop> {
    let mut items: Vec<Value> = Vec::new();
    for page in 0..max_pages {
        let (skip, take) = ((page * PAGE_SIZE).to_string(), PAGE_SIZE.to_string());
        let query = [("skip", skip.as_str()), ("take", take.as_str())];
        let answer = match api.get(path, &query, step).await {
            Ok(answer) => answer,
            Err(Stop::BudgetSpent) if may_be_cut_short => return Ok((items, true)),
            Err(stop) => return Err(stop),
        };
        let read = match answer.json {
            _ if answer.status == 204 => Vec::new(),
            Some(Value::Array(read)) => read,
            _ => {
                return Err(Failure {
                    status: Some(answer.status),
                    ..Failure::new(
                        FailureKind::Other,
                        format!(
                            "MobiControl answered the {step} with something that is not a list (HTTP {}).",
                            answer.status
                        ),
                    )
                }
                .into());
            }
        };
        let is_last = read.len() < PAGE_SIZE;
        items.extend(read);
        if is_last {
            return Ok((items, false));
        }
    }
    Ok((items, true))
}

/// `SotiSession.readFleet`.
pub async fn read_fleet(api: &mut Api) -> Result<FleetRead, Stop> {
    let (items, is_truncated) = read_pages(
        api,
        "/devices",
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
        let raw = object(Some(item));
        let Some(device) = parse_device(raw) else {
            continue;
        };
        if !seen.insert(device.id.clone()) {
            continue;
        }
        if let Some(at) = read_last_check_in(raw, listed_at) {
            fleet.check_ins.push(ProviderCheckIn {
                device_id: device.id.clone(),
                at,
            });
        }
        // A group is the path it is at.
        let path = &device.group_id;
        if !path.is_empty() && groups.insert(path.clone()) {
            fleet.groups.push(ProviderGroup {
                id: path.clone(),
                name: path.rsplit('/').next().unwrap_or(path).to_string(),
                path: path.clone(),
            });
        }
        fleet.devices.push(device);
    }
    if is_truncated {
        fleet.warnings.push(CUT_SHORT_WARNING.to_string());
    }
    fleet
}

/// `SotiSession.readApps`. MobiControl decodes an id in an address twice.
pub async fn read_apps(api: &mut Api, device_id: &str) -> Result<Vec<ProviderApp>, Stop> {
    let path = format!(
        "/devices/{}/installedApplications",
        encode(&encode(device_id))
    );
    let (items, _) = read_pages(api, &path, "app list request", MAX_APP_PAGES, false).await?;
    let mut seen = HashSet::new();
    Ok(items
        .iter()
        .filter_map(parse_app)
        .filter(|app| seen.insert(app.package_name.clone()))
        .collect())
}

/// `readSotiPlatform`.
fn read_platform(raw: &Map<String, Value>) -> Platform {
    let platform = match Platform::from_name(raw.get("Kind")) {
        Platform::Other => Platform::from_name(raw.get("Platform")),
        platform => platform,
    };
    let is_ipad = ["Model", "ProductName"].iter().any(|key| {
        let said = raw.get(*key).and_then(Value::as_str).unwrap_or("");
        said.trim().to_lowercase().starts_with("ipad")
    });
    if platform == Platform::Ios && is_ipad {
        Platform::IpadOs
    } else {
        platform
    }
}

/// `readSotiGroupPath`: `\\My Company\Stores` as `My Company/Stores`.
fn read_group_path(value: Option<&Value>) -> String {
    text(value, LONG_TEXT)
        .split('\\')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// `readSotiLastCheckIn`: now for one whose agent is connected, else the latest MobiControl
/// heard of it.
fn read_last_check_in(raw: &Map<String, Value>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if raw.get("IsAgentOnline").and_then(Value::as_bool) == Some(true) {
        return Some(now);
    }
    [
        "LastCheckInTime",
        "LastAgentConnectTime",
        "LastAgentDisconnectTime",
        "LastStatusUpdate",
    ]
    .iter()
    .filter_map(|key| real_date(raw.get(*key)))
    .max()
    .map(|at| at.min(now))
}

/// `parseSotiDevice`: one that is managed.
fn parse_device(raw: &Map<String, Value>) -> Option<ProviderDevice> {
    let id = short(raw.get("DeviceId"));
    let mode = compact(raw.get("Mode"));
    if id.is_empty() || !matches!(mode.as_str(), "" | "active" | "disabled") {
        return None;
    }
    let platform = read_platform(raw);
    let memory = object(raw.get("Memory"));
    let total_storage = number(memory.get("TotalStorage"));
    let free_storage = number(memory.get("AvailableStorage"));
    let mut details = Details::default();
    details.text(
        "operatingSystem",
        first([short(raw.get("Kind")), short(raw.get("Platform"))]),
    );
    details.text(
        "complianceState",
        first([
            short(raw.get("CompliancePolicyStatus")),
            match raw.get("ComplianceStatus").and_then(Value::as_bool) {
                Some(true) => "Compliant".to_string(),
                Some(false) => "NonCompliant".to_string(),
                None => String::new(),
            },
        ]),
    );
    details.text("mode", short(raw.get("Mode")));
    details.flag("isAgentOnline", raw.get("IsAgentOnline"));
    details.flag("isEncrypted", raw.get("IsEncrypted"));
    details.flag("isSupervised", raw.get("IsSupervised"));
    details.text("enrollmentType", short(raw.get("EnrollmentType")));
    details.text("totalStorage", gigabytes_of(total_storage));
    details.text("freeStorage", gigabytes_of(free_storage));
    details.text("totalRam", gigabytes_of(number(memory.get("TotalMemory"))));
    if details.has("totalStorage") || details.has("totalRam") {
        details.text("memoryUnits", "GB".to_string());
    }
    details.storage(total_storage, free_storage);
    details.charging(raw.get("IsCharging").and_then(Value::as_bool));
    Some(ProviderDevice {
        platform,
        name: short(raw.get("DeviceName")),
        serial_number: first([
            short(raw.get("HardwareSerialNumber")),
            short(raw.get("ManufacturerSerialNumber")),
        ]),
        imei: short(raw.get("IMEI_MEID_ESN")),
        manufacturer: short(raw.get("Manufacturer")),
        model: short(raw.get("Model")),
        os_version: short(raw.get("OSVersion")),
        build_number: short(raw.get("BuildVersion")),
        security_patch_level: if platform == Platform::Android {
            short(raw.get("BuildSecurityPatch"))
        } else {
            String::new()
        },
        agent_version: short(raw.get("AgentVersion")),
        state: (mode == "disabled").then_some(state::DISABLED),
        group_id: read_group_path(raw.get("Path")),
        battery_level: number(raw.get("BatteryStatus"))
            .filter(|level| (0.0..=100.0).contains(level))
            .and_then(whole),
        ip_addresses: Some(short(raw.get("Ipv6")))
            .filter(|address| !address.is_empty())
            .into_iter()
            .collect(),
        mac_address: first([mac(raw.get("WifiMAC")), mac(raw.get("MACAddress"))]),
        provisioned_at: real_date(raw.get("EnrollmentTime")),
        details: details.into_map(),
        id,
        ..ProviderDevice::default()
    })
}

/// `parseSotiApp`: one that is on the device.
fn parse_app(value: &Value) -> Option<ProviderApp> {
    let app = object(Some(value));
    let status = compact(app.get("Status"));
    if NOT_INSTALLED.contains(&status.as_str()) {
        return None;
    }
    let package_name = first([
        text(app.get("ApplicationId"), LONG_TEXT),
        text(app.get("Name"), LONG_TEXT),
    ]);
    let short_version = short(app.get("ShortVersion"));
    let version = short(app.get("Version"));
    let build = short(app.get("Build"));
    (!package_name.is_empty()).then(|| ProviderApp {
        package_name,
        app_name: short(app.get("Name")),
        version_code: if build.is_empty() && !short_version.is_empty() {
            version.clone()
        } else {
            build
        },
        version_name: first([short_version, version]),
        state: short(app.get("Status")),
        is_kiosk_app: false,
        is_managed_by_service: status == "managed",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_management::api::{Api, Budget};
    use crate::device_management::device::Provider;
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
                .unwrap_or_else(|| Ok(Answer::new(200, "[]".to_string())))
        }
    }

    fn soti_api(answers: Vec<Answer>) -> Result<Api, String> {
        let mut list = vec![Answer::new(
            200,
            json!({"access_token": "soti-tok", "expires_in": 3600}).to_string(),
        )];
        list.extend(answers);
        let transport = Arc::new(StubTransport(Mutex::new(
            list.into_iter().map(Ok).collect(),
        )));
        Api::new(
            Settings {
                provider: Provider::Soti,
                tenant: "mobicontrol.example.com".to_string(),
                credentials: Credentials::Soti {
                    client_id: "cid".to_string(),
                    client_secret: "csec".to_string(),
                    username: "admin".to_string(),
                    password: "pass".to_string(),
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
    async fn soti_probe_read_fleet_and_read_apps_cover_summary_and_errors() -> Result<(), String> {
        let mut api = soti_api(vec![
            Answer::new(200, json!([{"DeviceId": "s1"}]).to_string()),
            Answer::new(
                200,
                json!([{"Buckets": [{"Value": "Active", "Count": 4}, {"Value": "Disabled", "Count": 1}, {"Value": "Unmanaged", "Count": 9}]}])
                    .to_string(),
            ),
            Answer::new(
                200,
                json!([{"DeviceId": "s1", "Mode": "Active", "Kind": "AndroidPlus", "DeviceName": "Scanner 1", "Path": "\\\\Root\\Floor"}]).to_string(),
            ),
            Answer::new(
                200,
                json!([
                    {"ApplicationId": "com.soti.app", "Name": "Soti App", "Status": "Installed", "Version": "1.0"},
                    {"ApplicationId": "com.soti.bad", "Name": "Removed", "Status": "Uninstalled"}
                ])
                .to_string(),
            ),
        ])?;
        assert_eq!(probe_connection(&mut api).await.ok(), Some(Some(5)));
        let fleet = read_fleet(&mut api).await.ok().unwrap_or_default();
        assert_eq!(fleet.devices.len(), 1);
        assert_eq!(fleet.enterprise_id, "mobicontrol.example.com");
        let apps = read_apps(&mut api, "s1").await.ok().unwrap_or_default();
        assert_eq!(apps.len(), 1);

        let mut bad_api = soti_api(vec![Answer::new(200, json!({"error": "bad"}).to_string())])?;
        assert!(probe_connection(&mut bad_api).await.is_err());
        Ok(())
    }

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default()
    }

    #[test]
    fn a_managed_device_is_read_with_the_group_it_is_in() {
        let fleet = fleet_of(
            &[
                json!({
                    "DeviceId": "s1", "Mode": "Active", "Kind": "AndroidPlus",
                    "Path": "\\\\My Company\\Stores\\Lisbon", "DeviceName": "Till 1",
                    "ComplianceStatus": false, "IsCharging": true, "BatteryStatus": 40,
                    "Memory": { "TotalStorage": 32e9, "AvailableStorage": 8e9 },
                    "LastCheckInTime": "2025-12-17T08:00:00",
                    "LastAgentDisconnectTime": "2025-12-17T09:00:00Z"
                }),
                json!({ "DeviceId": "s2", "Mode": "Disabled", "Kind": "iOS", "ProductName": "iPad 9",
                        "IsAgentOnline": true }),
                json!({ "DeviceId": "s3", "Mode": "Unmanaged" }),
                json!({ "DeviceId": "s1" }),
            ],
            false,
            now(),
        );
        assert_eq!(fleet.devices.len(), 2);
        let [till, ipad] =
            [0, 1].map(|index| fleet.devices.get(index).cloned().unwrap_or_default());
        assert_eq!(till.platform, Platform::Android);
        assert_eq!(till.group_id, "My Company/Stores/Lisbon");
        assert_eq!(till.details["complianceState"], "NonCompliant");
        assert_eq!(till.details["isCharging"], true);
        assert_eq!(
            (ipad.platform, ipad.state),
            (Platform::IpadOs, Some(state::DISABLED))
        );
        assert_eq!(
            fleet.groups.first().map(|group| group.name.as_str()),
            Some("Lisbon")
        );
        let seen: Vec<i64> = fleet
            .check_ins
            .iter()
            .map(|check_in| (now() - check_in.at).num_minutes())
            .collect();
        assert_eq!(seen, vec![60, 0]);
    }

    #[test]
    fn an_installed_app_is_read_with_its_version_and_build() {
        let app = |value: Value| parse_app(&value);
        assert!(app(json!({ "Name": "Maps", "Status": "Needs Redemption" })).is_none());
        assert_eq!(
            app(
                json!({ "ApplicationId": "com.maps", "Name": "Maps", "Status": "Managed",
                        "ShortVersion": "4.1", "Version": "4.1.200" })
            ),
            Some(ProviderApp {
                package_name: "com.maps".to_string(),
                app_name: "Maps".to_string(),
                version_name: "4.1".to_string(),
                version_code: "4.1.200".to_string(),
                state: "Managed".to_string(),
                is_kiosk_app: false,
                is_managed_by_service: true,
            })
        );
    }

    #[tokio::test]
    async fn soti_probe_connection_and_read_pages_cover_204_non_array_and_budget_spent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. probe_connection succeeds on 204 + parses summary count
        let mut api1 = soti_api(vec![
            Answer::new(204, String::new()),
            Answer::new(
                200,
                json!([{"Buckets": [{"Value": "Active", "Count": 4}, {"Value": "Unmanaged", "Count": 2}]}]).to_string(),
            ),
        ])?;
        assert_eq!(probe_connection(&mut api1).await, Ok(Some(4)));

        // 2. read_fleet handles 204 empty page
        let mut api3 = soti_api(vec![Answer::new(204, String::new())])?;
        let fleet3 = read_fleet(&mut api3).await.map_err(|e| format!("{e:?}"))?;
        assert!(fleet3.devices.is_empty());

        // 3. read_fleet rejects non-array JSON
        let mut api4 = soti_api(vec![Answer::new(200, json!({"bad": true}).to_string())])?;
        assert!(matches!(read_fleet(&mut api4).await, Err(Stop::Failed(_))));

        // 4. read_pages returns truncated when budget spent with may_be_cut_short = true
        let tok = Answer::new(
            200,
            json!({"access_token": "soti-tok", "expires_in": 3600}).to_string(),
        );
        let transport = Arc::new(StubTransport(Mutex::new(VecDeque::from([Ok(tok)]))));
        let mut api5 = Api::new(
            Settings {
                provider: Provider::Soti,
                tenant: "mobicontrol.example.com".to_string(),
                credentials: Credentials::Soti {
                    client_id: "cid".to_string(),
                    client_secret: "csec".to_string(),
                    username: "admin".to_string(),
                    password: "pass".to_string(),
                },
            },
            transport,
            Budget {
                max_requests: 1,
                max_duration: Duration::from_secs(10),
                longest_pause: Duration::from_millis(1),
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        let (items5, trunc5) = read_pages(&mut api5, "/devices", "devices", 5, true)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(items5.is_empty() && trunc5);
        Ok(())
    }
}
