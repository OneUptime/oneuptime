//! Intune's fleet (Node's `Intune/IntuneConnector` and `IntuneParsers`), from Microsoft Graph:
//! the tenant's managed devices with their categories and last syncs, the apps Intune
//! detected on one, and an iPhone's or iPad's battery.

use super::api::{Api, Failure, Stop};
use super::device::{
    first, gigabytes_of, mac, number, object, real_date, short, text, whole, Details, FleetRead,
    Platform, ProviderApp, ProviderCheckIn, ProviderDevice, ProviderGroup, CUT_SHORT_WARNING,
    LONG_TEXT,
};
use crate::cloud_savings::cloud::FailureKind;
use crate::network_controller::meraki::encode;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashSet;

const MAX_DEVICE_PAGES: usize = 200;
const DEVICES_PATH: &str = "/v1.0/deviceManagement/managedDevices";
const OVERVIEW_PATH: &str = "/v1.0/deviceManagement/managedDeviceOverview";

/// `IntuneConnector.testConnection`: verifies managed device access and best-effort reads the
/// enrolled device overview count.
pub(crate) async fn probe_connection(api: &mut Api) -> Result<Option<u64>, Stop> {
    api.get(
        DEVICES_PATH,
        &[("$top", "1"), ("$select", "id")],
        "device list request",
    )
    .await?;

    let device_count = api
        .get(OVERVIEW_PATH, &[], "device overview request")
        .await
        .ok()
        .and_then(|overview| {
            number(object(overview.json.as_ref()).get("enrolledDeviceCount"))
                .filter(|count| *count >= 0.0)
                .map(|count| count.floor() as u64)
        });
    Ok(device_count)
}

fn device_path(device_id: &str) -> String {
    format!(
        "/beta/deviceManagement/managedDevices/{}",
        encode(device_id)
    )
}

/// `IntuneSession.readFleet`.
pub async fn read_fleet(api: &mut Api) -> Result<FleetRead, Stop> {
    let step = "device list request";
    let mut items: Vec<Value> = Vec::new();
    let mut is_truncated = false;
    let mut url = Some(api.url_of(DEVICES_PATH, &[]));
    let mut pages = 0;
    while let Some(address) = url.take() {
        if pages >= MAX_DEVICE_PAGES {
            is_truncated = true;
            break;
        }
        let answer = match api.get_url(address, step).await {
            Ok(answer) => answer,
            Err(Stop::BudgetSpent) => {
                is_truncated = true;
                break;
            }
            Err(stop) => return Err(stop),
        };
        pages += 1;
        let body = object(answer.json.as_ref());
        let Some(page) = body.get("value").and_then(Value::as_array) else {
            return Err(Failure {
                status: Some(answer.status),
                ..Failure::new(
                    FailureKind::Other,
                    format!(
                        "Microsoft Graph answered the {step} with something that is not a list (HTTP {}).",
                        answer.status
                    ),
                )
            }
            .into());
        };
        items.extend(page.iter().cloned());
        let next = body
            .get("@odata.nextLink")
            .and_then(Value::as_str)
            .filter(|next| !next.trim().is_empty());
        if let Some(next) = next {
            url = Some(api.next_page(next, step)?);
        }
    }
    let mut fleet = fleet_of(&items, is_truncated, Utc::now());
    fleet.enterprise_id = api.tenant().to_string();
    Ok(fleet)
}

/// The fleet a device list is.
fn fleet_of(items: &[Value], is_truncated: bool, listed_at: DateTime<Utc>) -> FleetRead {
    let mut fleet = FleetRead {
        is_device_list_complete: !is_truncated,
        is_group_list_complete: !is_truncated,
        check_in_window_end: (!is_truncated).then_some(listed_at),
        ..FleetRead::default()
    };
    let mut seen = HashSet::new();
    let mut groups = HashSet::new();
    let mut unreadable = 0;
    for item in items {
        let Some((device, last_sync)) = parse_device(item) else {
            unreadable += 1;
            continue;
        };
        if !seen.insert(device.id.clone()) {
            continue;
        }
        if let Some(at) = last_sync {
            fleet.check_ins.push(ProviderCheckIn {
                device_id: device.id.clone(),
                at: at.min(listed_at),
            });
        }
        // A category is Intune's group: its name is all there is of it.
        if !device.group_id.is_empty() && groups.insert(device.group_id.clone()) {
            fleet.groups.push(ProviderGroup {
                id: device.group_id.clone(),
                name: device.group_id.clone(),
                path: device.group_id.clone(),
            });
        }
        fleet.devices.push(device);
    }
    if unreadable > 0 {
        let (devices, were) = if unreadable == 1 {
            ("device", "was")
        } else {
            ("devices", "were")
        };
        fleet.warnings.push(format!(
            "{unreadable} {devices} in Intune's list had no ID and {were} left out."
        ));
    }
    if is_truncated {
        fleet.warnings.push(CUT_SHORT_WARNING.to_string());
    }
    fleet
}

/// `IntuneSession.readApps`.
pub async fn read_apps(api: &mut Api, device_id: &str) -> Result<Vec<ProviderApp>, Stop> {
    let answer = api
        .get(
            &device_path(device_id),
            &[("$select", "id"), ("$expand", "detectedApps")],
            "app list request",
        )
        .await?;
    Ok(parse_apps(answer.json.as_ref()))
}

/// `INTUNE_BATTERY_PLATFORMS`: whose battery Graph tells.
pub fn reads_battery_of(platform: Platform) -> bool {
    matches!(platform, Platform::Ios | Platform::IpadOs)
}

/// `IntuneSession.readBatteryLevel`.
pub async fn read_battery(api: &mut Api, device_id: &str) -> Result<Option<i32>, Stop> {
    let answer = api
        .get(
            &device_path(device_id),
            &[("$select", "id,hardwareInformation")],
            "battery request",
        )
        .await?;
    Ok(parse_battery(answer.json.as_ref()))
}

/// `parseIntuneDevice`: the device and when it last synced.
fn parse_device(value: &Value) -> Option<(ProviderDevice, Option<DateTime<Utc>>)> {
    let raw = object(Some(value));
    let id = short(raw.get("id"));
    if id.is_empty() {
        return None;
    }
    let model = short(raw.get("model"));
    let platform = match Platform::from_name(raw.get("operatingSystem")) {
        Platform::Ios if model.to_lowercase().starts_with("ipad") => Platform::IpadOs,
        platform => platform,
    };
    let category = Some(short(raw.get("deviceCategoryDisplayName")))
        .filter(|category| !category.eq_ignore_ascii_case("unknown"))
        .unwrap_or_default();
    let mut details = Details::default();
    for (key, field) in [
        ("operatingSystem", "operatingSystem"),
        ("complianceState", "complianceState"),
        ("ownership", "managedDeviceOwnerType"),
        ("enrollmentType", "deviceEnrollmentType"),
        ("enrollmentProfileName", "enrollmentProfileName"),
        ("managementAgent", "managementAgent"),
        ("deviceRegistrationState", "deviceRegistrationState"),
        ("azureADDeviceId", "azureADDeviceId"),
        ("jailBroken", "jailBroken"),
        ("meid", "meid"),
    ] {
        match raw.get(field) {
            value @ Some(Value::Bool(_)) => details.flag(key, value),
            value => details.text(key, short(value)),
        }
    }
    details.flag("isEncrypted", raw.get("isEncrypted"));
    details.flag("isSupervised", raw.get("isSupervised"));
    let total = number(raw.get("totalStorageSpaceInBytes"));
    let free = number(raw.get("freeStorageSpaceInBytes"));
    details.text("totalStorage", gigabytes_of(total));
    details.text("freeStorage", gigabytes_of(free));
    if details.has("totalStorage") {
        details.text("memoryUnits", "GB".to_string());
    }
    details.storage(total, free);
    let device = ProviderDevice {
        platform,
        name: short(raw.get("deviceName")),
        serial_number: short(raw.get("serialNumber")),
        imei: short(raw.get("imei")),
        manufacturer: short(raw.get("manufacturer")),
        model,
        os_version: short(raw.get("osVersion")),
        security_patch_level: if platform == Platform::Android {
            short(raw.get("androidSecurityPatchLevel"))
        } else {
            String::new()
        },
        group_id: category,
        mac_address: first([
            mac(raw.get("wiFiMacAddress")),
            mac(raw.get("ethernetMacAddress")),
        ]),
        provisioned_at: real_date(raw.get("enrolledDateTime")),
        details: details.into_map(),
        id,
        ..ProviderDevice::default()
    };
    Some((device, real_date(raw.get("lastSyncDateTime"))))
}

/// `parseIntuneDetectedApps`: each name once.
fn parse_apps(body: Option<&Value>) -> Vec<ProviderApp> {
    let mut seen = HashSet::new();
    object(body)
        .get("detectedApps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|app| object(Some(app)))
        .filter_map(|app| {
            let package_name = text(app.get("displayName"), LONG_TEXT);
            (!package_name.is_empty() && seen.insert(package_name.clone())).then(|| ProviderApp {
                package_name,
                app_name: short(app.get("displayName")),
                version_name: short(app.get("version")),
                ..ProviderApp::default()
            })
        })
        .collect()
}

/// `parseIntuneBatteryLevel`: 1 to 100; Graph writes 0 for none.
fn parse_battery(body: Option<&Value>) -> Option<i32> {
    let answer = object(body);
    let device = match answer.get("hardwareInformation") {
        None if object(answer.get("value")).contains_key("hardwareInformation") => {
            object(answer.get("value"))
        }
        _ => answer,
    };
    number(object(device.get("hardwareInformation")).get("batteryLevelPercentage"))
        .filter(|level| *level > 0.0 && *level <= 100.0)
        .and_then(whole)
        .map(|level| level.max(1))
}

#[cfg(test)]
mod tests {
    use super::super::device::iso;
    use super::*;
    use crate::device_management::api::{Api, Budget};
    use crate::device_management::device::Provider;
    use crate::device_management::settings::{Credentials, IntuneHosts, Settings};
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

    fn intune_api(answers: Vec<Answer>) -> Result<Api, String> {
        let mut list = vec![Answer::new(
            200,
            json!({"access_token": "graph-tok", "expires_in": 3600}).to_string(),
        )];
        list.extend(answers);
        let transport = Arc::new(StubTransport(Mutex::new(
            list.into_iter().map(Ok).collect(),
        )));
        Api::new(
            Settings {
                provider: Provider::Intune,
                tenant: "contoso.onmicrosoft.com".to_string(),
                credentials: Credentials::Intune {
                    client_id: "11111111-1111-1111-1111-111111111111".to_string(),
                    client_secret: "secret".to_string(),
                    hosts: IntuneHosts {
                        login: "https://login.microsoftonline.com",
                        graph: "https://graph.microsoft.com",
                    },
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
    async fn intune_probe_read_fleet_apps_and_battery_cover_odata_paging_and_errors(
    ) -> Result<(), String> {
        let mut api = intune_api(vec![
            Answer::new(200, json!({"value": [{"id": "d1"}]}).to_string()),
            Answer::new(200, json!({"enrolledDeviceCount": 14}).to_string()),
            Answer::new(
                200,
                json!({
                    "value": [{"id": "d1", "operatingSystem": "iOS", "deviceName": "iPhone 15", "deviceCategoryDisplayName": "Exec"}],
                    "@odata.nextLink": "https://graph.microsoft.com/v1.0/deviceManagement/managedDevices?$skiptoken=p2"
                })
                .to_string(),
            ),
            Answer::new(
                200,
                json!({"value": [{"id": "d2", "operatingSystem": "Android", "deviceName": "Pixel"}]}).to_string(),
            ),
            Answer::new(
                200,
                json!({"detectedApps": [{"displayName": "Slack", "version": "4.0"}]}).to_string(),
            ),
            Answer::new(
                200,
                json!({"hardwareInformation": {"batteryLevelPercentage": 88}}).to_string(),
            ),
        ])?;
        assert_eq!(probe_connection(&mut api).await.ok(), Some(Some(14)));
        let fleet = read_fleet(&mut api).await.ok().unwrap_or_default();
        assert_eq!(fleet.devices.len(), 2);
        assert_eq!(fleet.enterprise_id, "contoso.onmicrosoft.com");
        let apps = read_apps(&mut api, "d1").await.ok().unwrap_or_default();
        assert_eq!(apps.len(), 1);
        assert_eq!(read_battery(&mut api, "d1").await.ok(), Some(Some(88)));

        let mut bad_api = intune_api(vec![Answer::new(
            200,
            json!({"error": "not-list"}).to_string(),
        )])?;
        assert!(read_fleet(&mut bad_api).await.is_err());
        Ok(())
    }

    #[test]
    fn intune_s_devices_are_read_with_their_categories_and_syncs() {
        let now = DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default();
        let fleet = fleet_of(
            &[
                json!({
                    "id": "d1", "deviceName": "Ana's iPad", "operatingSystem": "iOS",
                    "model": "iPad Air", "deviceCategoryDisplayName": "Sales",
                    "lastSyncDateTime": "2025-12-17T09:00:00Z",
                    "enrolledDateTime": "0001-01-01T00:00:00Z",
                    "wiFiMacAddress": "AABBCC001122", "isEncrypted": true,
                    "totalStorageSpaceInBytes": 64_000_000_000_i64, "freeStorageSpaceInBytes": 0
                }),
                json!({
                    "id": "d2", "operatingSystem": "Android",
                    "deviceCategoryDisplayName": "Unknown",
                    "androidSecurityPatchLevel": "2025-11-05",
                    "lastSyncDateTime": "2999-01-01T00:00:00Z"
                }),
                json!({ "id": "d1" }),
                json!({ "deviceName": "no id" }),
            ],
            false,
            now,
        );
        let names: Vec<(&str, &str, &str)> = fleet
            .devices
            .iter()
            .map(|device| {
                (
                    device.id.as_str(),
                    device.platform.as_str(),
                    device.group_id.as_str(),
                )
            })
            .collect();
        assert_eq!(
            names,
            vec![("d1", "ipados", "Sales"), ("d2", "android", "")]
        );
        assert_eq!(fleet.groups.len(), 1);
        let first = fleet.devices.first().cloned().unwrap_or_default();
        assert_eq!(first.provisioned_at, None);
        assert_eq!(first.mac_address, "aa:bb:cc:00:11:22");
        assert_eq!(first.details["totalStorage"], "64");
        assert_eq!(first.details.get("storageFreeBytes"), None);
        assert_eq!(
            fleet
                .check_ins
                .iter()
                .map(|check_in| iso(check_in.at))
                .collect::<Vec<_>>(),
            vec!["2025-12-17T09:00:00.000Z", "2025-12-17T10:00:00.000Z"]
        );
        assert_eq!(
            fleet.warnings,
            vec!["1 device in Intune's list had no ID and was left out."]
        );
        assert!(fleet.check_in_window_end.is_some());
        let cut = fleet_of(&[], true, now);
        assert!(!cut.is_device_list_complete && cut.check_in_window_end.is_none());
        assert_eq!(cut.warnings, vec![CUT_SHORT_WARNING]);
    }

    #[test]
    fn detected_apps_and_batteries_are_read() {
        let apps = parse_apps(Some(&json!({ "detectedApps": [
            { "displayName": "Teams", "version": "1.2" },
            { "displayName": "Teams", "version": "1.3" },
            { "version": "9" }
        ] })));
        assert_eq!(apps.len(), 1);
        assert_eq!(
            apps.first().map(|app| app.version_name.as_str()),
            Some("1.2")
        );
        let battery = |level: Value| {
            parse_battery(Some(
                &json!({ "hardwareInformation": { "batteryLevelPercentage": level } }),
            ))
        };
        assert_eq!(battery(json!(71.6)), Some(72));
        assert_eq!(battery(json!(0.2)), Some(1));
        assert_eq!(battery(json!(0)), None);
        assert_eq!(battery(json!(null)), None);
        assert_eq!(
            parse_battery(Some(
                &json!({ "value": { "hardwareInformation": { "batteryLevelPercentage": 5 } } })
            )),
            Some(5)
        );
    }
}
