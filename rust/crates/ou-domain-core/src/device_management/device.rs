//! A managed device as its service tells of it, whichever service it is (Node's
//! `DeviceManagementTypes`, `ManagedDevicePlatform` and `ManagedDeviceStatus`), and how the
//! services' answers are read without trusting them.

use crate::network_controller::meraki::substring_utf16;
use chrono::{DateTime, NaiveDate, SecondsFormat, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// How long a name, a version or an id is (`MAX_SHORT_TEXT_LENGTH`).
pub const SHORT_TEXT: usize = 100;
/// How long a path or a package name is (`MAX_LONG_TEXT_LENGTH`).
pub const LONG_TEXT: usize = 500;
/// The addresses one device keeps (`MAX_IP_ADDRESSES`).
pub const MAX_IP_ADDRESSES: usize = 10;

/// A device management service (`DeviceManagementProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// Esper.
    Esper,
    /// Microsoft Intune.
    Intune,
    /// Workspace ONE UEM.
    WorkspaceOne,
    /// SOTI MobiControl.
    Soti,
}

impl Provider {
    /// `readDeviceManagementProvider`: one that is none is Esper.
    pub fn read(text: &str) -> Self {
        match text {
            "intune" => Self::Intune,
            "workspaceone" | "workspace-one" => Self::WorkspaceOne,
            "soti" => Self::Soti,
            _ => Self::Esper,
        }
    }

    /// As the connection keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Esper => "esper",
            Self::Intune => "intune",
            Self::WorkspaceOne => "workspaceone",
            Self::Soti => "soti",
        }
    }

    /// `getDeviceManagementProviderShortTitle`.
    pub(crate) fn short_title(self) -> &'static str {
        match self {
            Self::Esper => "Esper",
            Self::Intune => "Intune",
            Self::WorkspaceOne => "Workspace ONE",
            Self::Soti => "SOTI",
        }
    }

    /// `getDeviceManagementProviderTitle`.
    pub fn title(self) -> &'static str {
        match self {
            Self::Esper => "Esper",
            Self::Intune => "Microsoft Intune",
            Self::WorkspaceOne => "Workspace ONE UEM",
            Self::Soti => "SOTI MobiControl",
        }
    }
}

/// What a device runs (`ManagedDevicePlatform`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Platform {
    /// Android.
    #[default]
    Android,
    /// iOS.
    Ios,
    /// iPadOS.
    IpadOs,
    /// tvOS.
    TvOs,
    /// macOS.
    MacOs,
    /// Windows.
    Windows,
    /// Linux.
    Linux,
    /// Anything else.
    Other,
}

impl Platform {
    /// As a device keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Android => "android",
            Self::Ios => "ios",
            Self::IpadOs => "ipados",
            Self::TvOs => "tvos",
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }

    /// `readManagedDevicePlatform`: a device that says none is Android, as they all were.
    pub fn read(text: Option<&str>) -> Self {
        match text.unwrap_or("") {
            "" | "android" => Self::Android,
            "ios" => Self::Ios,
            "ipados" => Self::IpadOs,
            "tvos" => Self::TvOs,
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            _ => Self::Other,
        }
    }

    /// `readManagedDevicePlatformFromName`: however a service writes it.
    pub fn from_name(name: Option<&Value>) -> Self {
        let name = compact(name);
        match name.as_str() {
            "" => Self::Other,
            "ipados" | "ipad" => Self::IpadOs,
            "ios" | "iphone" | "ipod" | "iphoneos" | "apple" => Self::Ios,
            "tvos" | "appletv" => Self::TvOs,
            "macos" | "macosx" | "osx" | "appleosx" | "mac" => Self::MacOs,
            "winrt" | "win" => Self::Windows,
            name if name.starts_with("android") => Self::Android,
            name if name.starts_with("windows") => Self::Windows,
            name if name.starts_with("linux") => Self::Linux,
            _ => Self::Other,
        }
    }

    /// `isAppleManagedDevicePlatform`.
    pub fn is_apple(self) -> bool {
        matches!(self, Self::Ios | Self::IpadOs | Self::TvOs | Self::MacOs)
    }

    /// `getManagedDeviceOperatingSystemName`: its name, or what the service calls one that is
    /// none of these.
    pub fn operating_system(self, said: &str) -> String {
        match self {
            Self::Android => "Android",
            Self::Ios => "iOS",
            Self::IpadOs => "iPadOS",
            Self::TvOs => "tvOS",
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
            Self::Linux => "Linux",
            Self::Other => said.trim(),
        }
        .to_string()
    }
}

/// How a device is doing (`ManagedDeviceStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// It checked in lately.
    Online,
    /// It did not.
    Offline,
    /// It is being set up.
    Provisioning,
    /// Setting it up failed.
    OnboardingFailed,
    /// It is turned off in the service.
    Disabled,
    /// It is being reset.
    Wiping,
    /// The service no longer has it.
    Removed,
}

/// Esper's states (`EsperDeviceState`), which the other services' devices borrow the meaning
/// of.
pub mod state {
    /// It is on.
    pub const ONLINE: i32 = 1;
    /// It is turned off.
    pub const DISABLED: i32 = 20;
    /// It is being reset.
    pub const FACTORY_RESET: i32 = 70;
    /// Setting it up failed.
    pub const ONBOARDING_FAILED: i32 = 90;
    /// The states of a device being set up (`ESPER_PROVISIONING_STATES`).
    pub const PROVISIONING: [i32; 15] = [
        30, 40, 50, 80, 100, 110, 120, 130, 140, 150, 160, 170, 180, 190, 200,
    ];
}

/// `getManagedDeviceOnlineWindowMinutes`: how long after its last check-in a device is online.
/// Esper's and SOTI's agents report all the time; the others, and Apple's devices, once in a
/// few hours.
fn online_window_minutes(provider: Provider, platform: Platform) -> i64 {
    let reports_all_the_time =
        matches!(provider, Provider::Esper | Provider::Soti) && !platform.is_apple();
    if reports_all_the_time {
        30
    } else {
        24 * 60
    }
}

/// `getManagedDeviceStatus`.
pub fn status_of(
    provider: Provider,
    platform: Platform,
    provider_state: Option<i32>,
    last_check_in_at: Option<DateTime<Utc>>,
    is_removed: bool,
    now: DateTime<Utc>,
) -> Status {
    if is_removed {
        return Status::Removed;
    }
    match provider_state {
        Some(state::DISABLED) => return Status::Disabled,
        Some(state::FACTORY_RESET) => return Status::Wiping,
        Some(state::ONBOARDING_FAILED) => return Status::OnboardingFailed,
        Some(state) if state::PROVISIONING.contains(&state) => return Status::Provisioning,
        _ => {}
    }
    let is_online = match last_check_in_at {
        Some(at) => {
            (now - at).num_milliseconds() <= online_window_minutes(provider, platform) * 60_000
        }
        None => provider_state == Some(state::ONLINE),
    };
    if is_online {
        Status::Online
    } else {
        Status::Offline
    }
}

/// A device as its service lists it (`ProviderDevice`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderDevice {
    /// The service's id of it.
    pub id: String,
    /// What it runs.
    pub platform: Platform,
    /// Its name.
    pub name: String,
    /// What it is also called.
    pub alias: String,
    /// Its serial number.
    pub serial_number: String,
    /// Its IMEI.
    pub imei: String,
    /// Who made it.
    pub manufacturer: String,
    /// Under which brand.
    pub brand: String,
    /// Its model.
    pub model: String,
    /// The version of what it runs.
    pub os_version: String,
    /// Its build.
    pub build_number: String,
    /// Its security patch level.
    pub security_patch_level: String,
    /// The version of the service's agent on it.
    pub agent_version: String,
    /// Its state.
    pub state: Option<i32>,
    /// Its group.
    pub group_id: String,
    /// Whether it is locked to an app.
    pub is_kiosk_mode: Option<bool>,
    /// Its battery, in percent.
    pub battery_level: Option<i32>,
    /// Its addresses.
    pub ip_addresses: Vec<String>,
    /// Its MAC.
    pub mac_address: String,
    /// When it was set up.
    pub provisioned_at: Option<DateTime<Utc>>,
    /// The rest a person may look up.
    pub details: Map<String, Value>,
}

/// A group of devices (`ProviderGroup`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderGroup {
    /// The service's id of it.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Where it is, from the top.
    pub path: String,
}

/// When a device last checked in (`ProviderCheckIn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCheckIn {
    /// The device.
    pub device_id: String,
    /// When.
    pub at: DateTime<Utc>,
}

/// An app on a device (`ProviderApp`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderApp {
    /// What tells it apart.
    pub package_name: String,
    /// Its name.
    pub app_name: String,
    /// Its version.
    pub version_name: String,
    /// Its build.
    pub version_code: String,
    /// Its state.
    pub state: String,
    /// Whether the device is locked to it.
    pub is_kiosk_app: bool,
    /// Whether the service put it there.
    pub is_managed_by_service: bool,
}

/// What a read of a fleet found (`DeviceManagementFleetRead`).
#[derive(Debug, Clone, Default)]
pub struct FleetRead {
    /// The enterprise the devices are in, where the service asks for it again.
    pub enterprise_id: String,
    /// What the signed-in user is, where the service says.
    pub role: String,
    /// The devices.
    pub devices: Vec<ProviderDevice>,
    /// Whether those are all of them.
    pub is_device_list_complete: bool,
    /// Their groups.
    pub groups: Vec<ProviderGroup>,
    /// Whether those are all of them.
    pub is_group_list_complete: bool,
    /// When devices checked in.
    pub check_ins: Vec<ProviderCheckIn>,
    /// Up to when check-ins are known; `None` when some were not read.
    pub check_in_window_end: Option<DateTime<Utc>>,
    /// What the person should know.
    pub warnings: Vec<String>,
}

/// What is said of a device list that was cut short.
pub const CUT_SHORT_WARNING: &str = "The device list was cut short this time: devices missing from it were not marked removed, and the next read carries on.";

type Object = Map<String, Value>;

/// An object's fields, or none.
pub fn object(value: Option<&Value>) -> &Object {
    static EMPTY: std::sync::LazyLock<Object> = std::sync::LazyLock::new(Object::new);
    value.and_then(Value::as_object).unwrap_or(&EMPTY)
}

/// `cleanText`: text or a number, control characters as spaces, trimmed and cut.
pub fn text(value: Option<&Value>, max: usize) -> String {
    let raw = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => return String::new(),
    };
    clean(&raw, max)
}

/// [`text`] of a string.
pub fn clean(raw: &str, max: usize) -> String {
    let cleaned: String = substring_utf16(raw, max * 4)
        .chars()
        .map(|ch| {
            if (ch as u32) < 0x20 || ch as u32 == 0x7f {
                ' '
            } else {
                ch
            }
        })
        .collect();
    substring_utf16(cleaned.trim(), max).trim().to_string()
}

/// [`text`] of a short field.
pub fn short(value: Option<&Value>) -> String {
    text(value, SHORT_TEXT)
}

/// The first that says something.
pub fn first(texts: impl IntoIterator<Item = String>) -> String {
    texts
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

/// `compact`: the letters and digits of a word, lower case.
pub fn compact(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// `readNumber`: a number, or text that is one.
pub fn number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse().ok(),
        _ => None,
    }
    .filter(|number: &f64| number.is_finite())
}

/// A number to the nearest whole one, as an integer column keeps it.
pub fn whole(number: f64) -> Option<i32> {
    let rounded = number.round();
    (f64::from(i32::MIN)..=f64::from(i32::MAX))
        .contains(&rounded)
        .then_some(rounded as i32)
}

/// A date of a service's answer: an instant, a day, or a time without a zone, read as UTC.
pub fn date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(at.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(at) = chrono::NaiveDateTime::parse_from_str(text, format) {
            return Some(Utc.from_utc_datetime(&at));
        }
    }
    let day = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    Some(Utc.from_utc_datetime(&day.and_hms_opt(0, 0, 0)?))
}

/// A date no older than 2000: services write 0001-01-01 for none.
pub fn real_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    const EARLIEST_MS: i64 = 946_684_800_000;
    date(value).filter(|at| at.timestamp_millis() >= EARLIEST_MS)
}

/// `toISOString`.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `normalizeMacAddress`: twelve hex digits as `aa:bb:cc:dd:ee:ff`; none for all zeros and for
/// the one Android gives every app.
pub fn mac(value: Option<&Value>) -> String {
    let mut hex = String::new();
    for ch in value
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase()
        .chars()
    {
        if ch.is_ascii_hexdigit() {
            hex.push(ch);
        } else if !matches!(ch, ':' | '-' | '.') {
            return String::new();
        }
    }
    let is_placeholder = hex.chars().all(|ch| ch == '0') || hex == "020000000000";
    if hex.len() != 12 || is_placeholder {
        return String::new();
    }
    (0..12)
        .step_by(2)
        .map(|at| &hex[at..at + 2])
        .collect::<Vec<_>>()
        .join(":")
}

/// `bytesToGigabytes`: to one decimal, or empty.
pub fn gigabytes_of(bytes: Option<f64>) -> String {
    gigabytes(bytes.map(|bytes| bytes / 1e9))
}

/// Gigabytes to one decimal, or empty.
pub fn gigabytes(size: Option<f64>) -> String {
    match size {
        Some(size) if size > 0.0 => format!("{}", (size * 10.0).round() / 10.0),
        _ => String::new(),
    }
}

/// A device's details as they are gathered (`keep`, `putDetail`).
#[derive(Debug, Default)]
pub struct Details(Map<String, Value>);

impl Details {
    /// A text that says something.
    pub fn text(&mut self, key: &str, value: String) {
        if !value.is_empty() {
            self.0.insert(key.to_string(), json!(value));
        }
    }

    /// What a service says of `key`, as it says it: text, a number or a yes or no
    /// (`putDetail`).
    pub fn said(&mut self, key: &str, value: Option<&Value>) {
        match value {
            Some(Value::String(_)) => self.text(key, short(value)),
            Some(Value::Number(_)) => self.number(key, number(value)),
            Some(Value::Bool(_)) => self.flag(key, value),
            _ => {}
        }
    }

    /// A yes or no.
    pub fn flag(&mut self, key: &str, value: Option<&Value>) {
        if let Some(flag) = value.and_then(Value::as_bool) {
            self.0.insert(key.to_string(), json!(flag));
        }
    }

    /// A number, whole where it is.
    pub fn number(&mut self, key: &str, value: Option<f64>) {
        if let Some(number) = value {
            let is_whole = number.fract() == 0.0 && number.abs() < 9e15;
            let number = if is_whole {
                json!(number as i64)
            } else {
                json!(number)
            };
            self.0.insert(key.to_string(), number);
        }
    }

    /// Whether `key` is among them.
    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    /// `getManagedDeviceStorageDetails`: how large its storage is and what is free, in bytes,
    /// which its storage alert reads.
    pub fn storage(&mut self, total: Option<f64>, free: Option<f64>) {
        for (key, bytes) in [("storageTotalBytes", total), ("storageFreeBytes", free)] {
            self.number(key, bytes.filter(|bytes| *bytes > 0.0).map(f64::round));
        }
    }

    /// `getManagedDeviceChargingDetails`.
    pub fn charging(&mut self, is_charging: Option<bool>) {
        if let Some(is_charging) = is_charging {
            self.0.insert("isCharging".to_string(), json!(is_charging));
        }
    }

    /// The details.
    pub fn into_map(self) -> Map<String, Value> {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        date(Some(&json!(text))).unwrap_or_default()
    }

    #[test]
    fn a_platform_is_read_however_a_service_writes_it() {
        let from = |name: &str| Platform::from_name(Some(&json!(name)));
        assert_eq!(from("Android Enterprise"), Platform::Android);
        assert_eq!(from("iPadOS"), Platform::IpadOs);
        assert_eq!(from("Apple iOS"), Platform::Other);
        assert_eq!(from("apple"), Platform::Ios);
        assert_eq!(from("Mac OS X"), Platform::MacOs);
        assert_eq!(from("Windows10"), Platform::Windows);
        assert_eq!(from("ChromeOS"), Platform::Other);
        assert_eq!(Platform::from_name(None), Platform::Other);
        assert_eq!(Platform::read(None), Platform::Android);
        assert_eq!(Platform::Other.operating_system(" ChromeOS "), "ChromeOS");
    }

    #[test]
    fn a_device_is_online_for_as_long_as_its_service_takes_to_hear_of_it() {
        let now = at("2026-12-17T10:00:00Z");
        let seen = |provider, platform, at_text: &str| {
            status_of(provider, platform, None, Some(at(at_text)), false, now)
        };
        use Platform::{Android, Ios};
        use Provider::{Esper, Intune};
        assert_eq!(seen(Esper, Android, "2026-12-17T09:30:00Z"), Status::Online);
        assert_eq!(
            seen(Esper, Android, "2026-12-17T09:29:00Z"),
            Status::Offline
        );
        // Apple's devices, and Intune's, report once in a few hours.
        assert_eq!(seen(Esper, Ios, "2026-12-16T11:00:00Z"), Status::Online);
        assert_eq!(
            seen(Intune, Android, "2026-12-16T11:00:00Z"),
            Status::Online
        );
        assert_eq!(
            seen(Intune, Android, "2026-12-16T09:00:00Z"),
            Status::Offline
        );
        let state = |state| status_of(Esper, Android, Some(state), None, false, now);
        assert_eq!(state(state::ONLINE), Status::Online);
        assert_eq!(state(state::DISABLED), Status::Disabled);
        assert_eq!(state(80), Status::Provisioning);
        assert_eq!(
            status_of(Esper, Android, Some(1), None, true, now),
            Status::Removed
        );
    }

    #[test]
    fn what_a_service_says_is_read_without_trusting_it() {
        assert_eq!(text(Some(&json!(" a\u{0}b ")), 10), "a b");
        assert_eq!(text(Some(&json!(12)), 10), "12");
        assert_eq!(text(Some(&json!({"a": 1})), 10), "");
        assert_eq!(mac(Some(&json!("AA-BB-CC-00-11-22"))), "aa:bb:cc:00:11:22");
        for none in [
            "00:00:00:00:00:00",
            "02:00:00:00:00:00",
            "not a mac",
            "aa:bb",
        ] {
            assert_eq!(mac(Some(&json!(none))), "", "{none}");
        }
        assert_eq!(real_date(Some(&json!("0001-01-01T00:00:00Z"))), None);
        assert_eq!(
            real_date(Some(&json!("2026-12-17T10:00:00.1234567"))),
            Some(at("2026-12-17T10:00:00.1234567Z"))
        );
        assert_eq!(gigabytes_of(Some(63_912_345_600.0)), "63.9");
        assert_eq!(gigabytes_of(Some(64e9)), "64");
        assert_eq!(gigabytes_of(Some(-1.0)), "");
    }

    #[test]
    fn details_keep_only_what_is_said() {
        let mut details = Details::default();
        details.text("model", String::new());
        details.text("os", "Android".to_string());
        details.flag("isSupervised", Some(&json!("yes")));
        details.storage(Some(64e9), Some(0.0));
        details.charging(Some(false));
        assert_eq!(
            Value::Object(details.into_map()),
            json!({ "os": "Android", "storageTotalBytes": 64_000_000_000_i64, "isCharging": false })
        );
    }
}
