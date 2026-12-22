//! What a Traffic page says of the project's Meraki connections and of the appliance a device
//! is: Node's `NetworkControllerConnectionHealth.ts`, `NetworkControllerReadSummary.ts`,
//! `readNetworkControllerConfig`, `NetworkDeviceDiscoveredDetails.ts`'s controller reading and
//! `NetworkTrafficUsageSummary.getDeviceAppliance` / `getUplinksReadTo`, at 9d77202ce4e.

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_db_ch::parse_datetime_value;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type Row = Map<String, Value>;

/// How often a connection may be read, in minutes; anything else reads as the default.
const READ_INTERVALS_IN_MINUTES: [u64; 5] = [5, 10, 15, 30, 60];
const DEFAULT_READ_INTERVAL_IN_MINUTES: u64 = 5;
/// The longest organization name kept.
const MAX_ORGANIZATION_NAME_LENGTH: usize = 100;
/// What a device's discovered details are read of, at most (`MAX_INPUT_SCAN_LENGTH`).
const MAX_INPUT_SCAN_LENGTH: usize = 1024;
/// The longest a reader's ID is kept (`MAX_DISCOVERY_READER_ID_LENGTH`).
const MAX_DISCOVERY_READER_ID_LENGTH: usize = 100;
/// The longest a serial number is compared (`MAX_LIKENESS_NAME_LENGTH`).
const MAX_SERIAL_KEY_LENGTH: usize = 255;
/// The Meraki product type of the appliances: the MX and Z lines.
const APPLIANCE_PRODUCT_TYPE: &str = "appliance";
/// The product types Meraki names (`NETWORK_CONTROLLER_PRODUCT_TYPES`).
const PRODUCT_TYPES: [&str; 10] = [
    "appliance",
    "switch",
    "wireless",
    "camera",
    "sensor",
    "cellularGateway",
    "wirelessController",
    "campusGateway",
    "secureConnect",
    "systemsManager",
];
/// How far back an appliance a device can be linked to was last reported
/// (`LINKABLE_APPLIANCE_DAYS`).
pub(super) const LINKABLE_APPLIANCE_DAYS: i64 = 7;

fn text(row: &Row, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn time(row: &Row, column: &str) -> Option<DateTime<Utc>> {
    row.get(column)
        .filter(|value| !value.is_null())
        .and_then(|value| parse_datetime_value(value).ok())
}

/// A JSON column as an object: as stored, or as the text of one.
fn object(value: Option<&Value>) -> Option<Map<String, Value>> {
    match value? {
        Value::Object(object) => Some(object.clone()),
        Value::String(text) => match serde_json::from_str(text).ok()? {
            Value::Object(object) => Some(object),
            _ => None,
        },
        _ => None,
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A JavaScript string's `length`: what Node's limits count.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The first `length` UTF-16 units of `text`, as JavaScript's `substring(0, length)` keeps them
/// (never half a character).
fn js_prefix(text: &str, length: usize) -> &str {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > length {
            return &text[..index];
        }
    }
    text
}

/// How a connection is doing (`NetworkControllerConnectionStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConnectionStatus {
    Off,
    Waiting,
    Healthy,
    Partial,
    Failing,
    Stale,
}

impl ConnectionStatus {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Waiting => "waiting",
            Self::Healthy => "healthy",
            Self::Partial => "partial",
            Self::Failing => "failing",
            Self::Stale => "stale",
        }
    }
}

/// What the last read of a connection recorded (`readNetworkControllerReadSummary`), as far as
/// a Traffic page reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ReadSummary {
    /// `success`, `partial` or `failed`.
    status: String,
    organization_name: String,
    newest_uplink_at: Option<String>,
    warnings: Vec<String>,
}

fn read_summary(value: Option<&Value>) -> Option<ReadSummary> {
    let summary = object(value)?;
    let status = summary.get("status").and_then(Value::as_str)?;
    if !matches!(status, "success" | "partial" | "failed") {
        return None;
    }
    Some(ReadSummary {
        status: status.to_string(),
        organization_name: text(&summary, "organizationName"),
        newest_uplink_at: Some(text(&summary, "newestUplinkAt")).filter(|at| !at.is_empty()),
        warnings: summary
            .get("warnings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|warning| !warning.is_empty())
            .take(10)
            .map(str::to_string)
            .collect(),
    })
}

/// How often the connection is read (`readNetworkControllerReadInterval`).
fn read_interval_in_minutes(value: Option<&Value>) -> u64 {
    let minutes = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    READ_INTERVALS_IN_MINUTES
        .into_iter()
        .find(|interval| minutes == Some(*interval as f64))
        .unwrap_or(DEFAULT_READ_INTERVAL_IN_MINUTES)
}

/// An organization's name, one line of at most 100 characters (`cleanOrganizationName`).
fn clean_organization_name(value: Option<&Value>) -> String {
    let Some(name) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let cleaned: String = js_prefix(name, MAX_ORGANIZATION_NAME_LENGTH * 4)
        .chars()
        .map(|character| match character {
            '\u{0}'..='\u{1f}' | '\u{7f}' => ' ',
            other => other,
        })
        .collect();
    js_prefix(cleaned.trim(), MAX_ORGANIZATION_NAME_LENGTH)
        .trim()
        .to_string()
}

/// After how long without a read that worked a connection is stale
/// (`getNetworkControllerStaleAfterMinutes`).
fn stale_after(read_interval_in_minutes: u64) -> TimeDelta {
    let minutes = (read_interval_in_minutes * 3 + 10).max(30);
    TimeDelta::minutes(i64::try_from(minutes).unwrap_or(30))
}

/// A connection, as the page says how it is doing (`toPageConnection`): never its key.
#[derive(Debug, Clone)]
pub(super) struct PageConnection {
    pub(super) id: String,
    pub(super) status: ConnectionStatus,
    /// Where its newest read got to, if it recorded that.
    newest_uplink_at: Option<DateTime<Utc>>,
    json: Value,
}

impl PageConnection {
    /// The connection `row` (a `NetworkControllerConnection`) as of `now`.
    pub(super) fn of(row: &Row, now: DateTime<Utc>) -> Self {
        let config = object(row.get("config")).unwrap_or_default();
        let summary = read_summary(row.get("lastPullResult"));
        let interval = read_interval_in_minutes(config.get("readIntervalInMinutes"));
        let last_pulled_at = time(row, "lastPulledAt");
        let last_successful_pull_at = time(row, "lastSuccessfulPullAt");
        let last_error = Some(text(row, "lastError")).filter(|error| !error.is_empty());
        let status = health(&ConnectionHealthInput {
            is_off: row.get("isEnabled").and_then(Value::as_bool) == Some(false),
            created_at: time(row, "createdAt"),
            last_pulled_at,
            last_successful_pull_at,
            has_error: last_error.is_some(),
            last_read_status: summary.as_ref().map(|summary| summary.status.as_str()),
            read_interval_in_minutes: interval,
            now,
        });
        let organization_name = summary
            .as_ref()
            .map(|summary| summary.organization_name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| clean_organization_name(config.get("organizationName")));
        let id = text(row, "_id");
        let mut json = json!({
            "id": id,
            "name": text(row, "name"),
            "provider": text(row, "provider"),
            "organizationName": organization_name,
            "status": status.as_str(),
            "readIntervalInMinutes": interval,
        });
        if let Some(object) = json.as_object_mut() {
            if let Some(at) = last_pulled_at {
                object.insert("lastPulledAt".into(), json!(iso(at)));
            }
            if let Some(at) = last_successful_pull_at {
                object.insert("lastSuccessfulPullAt".into(), json!(iso(at)));
            }
            if let Some(error) = &last_error {
                object.insert("lastError".into(), json!(error));
            }
            if let Some(warning) = summary
                .as_ref()
                .filter(|summary| summary.status == "partial")
                .and_then(|summary| summary.warnings.first())
            {
                object.insert("warning".into(), json!(warning));
            }
        }
        Self {
            id,
            status,
            newest_uplink_at: summary
                .and_then(|summary| summary.newest_uplink_at)
                .and_then(|at| parse_datetime_value(&json!(at)).ok()),
            json,
        }
    }

    pub(super) fn to_json(&self) -> Value {
        self.json.clone()
    }
}

struct ConnectionHealthInput<'a> {
    is_off: bool,
    created_at: Option<DateTime<Utc>>,
    last_pulled_at: Option<DateTime<Utc>>,
    last_successful_pull_at: Option<DateTime<Utc>>,
    has_error: bool,
    last_read_status: Option<&'a str>,
    read_interval_in_minutes: u64,
    now: DateTime<Utc>,
}

/// How a connection is doing (`getNetworkControllerConnectionHealth`).
fn health(input: &ConnectionHealthInput<'_>) -> ConnectionStatus {
    let ConnectionHealthInput {
        is_off,
        created_at,
        last_pulled_at,
        last_successful_pull_at,
        has_error,
        last_read_status,
        read_interval_in_minutes,
        now,
    } = *input;
    if is_off {
        return ConnectionStatus::Off;
    }
    let stale_after = stale_after(read_interval_in_minutes);
    let failed_since_success = match (last_successful_pull_at, last_pulled_at) {
        (None, _) => true,
        (Some(success), Some(pulled)) => pulled > success,
        (Some(_), None) => false,
    };
    if has_error && failed_since_success {
        return ConnectionStatus::Failing;
    }
    let Some(last_successful_pull_at) = last_successful_pull_at else {
        let never_read = last_pulled_at.is_none();
        let is_old = created_at.is_some_and(|created_at| now - created_at > stale_after);
        return match is_old && never_read {
            true => ConnectionStatus::Stale,
            false => ConnectionStatus::Waiting,
        };
    };
    if now - last_successful_pull_at > stale_after {
        return ConnectionStatus::Stale;
    }
    if last_read_status == Some("partial") {
        return ConnectionStatus::Partial;
    }
    ConnectionStatus::Healthy
}

/// How far a page's uplinks have been read (`getUplinksReadTo`): of the connections whose
/// uplinks are on the page, each one's newest window read, or its newest row if that is later;
/// as far as all those still reading have got; when all of them stopped, as far as the newest
/// did. `None` when no uplink is on the page.
pub(super) fn uplinks_read_to(
    connections: &[PageConnection],
    uplink_ends: &BTreeMap<String, DateTime<Utc>>,
) -> Option<String> {
    let mut reading = Vec::new();
    let mut stopped = Vec::new();
    for connection in connections {
        let Some(row_end) = uplink_ends.get(&connection.id) else {
            continue;
        };
        let end = match connection.newest_uplink_at {
            Some(newest_read) => newest_read.max(*row_end),
            None => *row_end,
        };
        match connection.status {
            ConnectionStatus::Healthy | ConnectionStatus::Partial => reading.push(end),
            _ => stopped.push(end),
        }
    }
    match reading.into_iter().min() {
        Some(end) => Some(iso(end)),
        None => stopped.into_iter().max().map(iso),
    }
}

/// A serial number as appliances are compared by (`toSerialKey`).
pub(super) fn serial_key(value: Option<&Value>) -> String {
    match value.and_then(Value::as_str) {
        Some(serial) => js_prefix(serial.trim(), MAX_SERIAL_KEY_LENGTH).to_uppercase(),
        None => String::new(),
    }
}

/// One line of discovered text: runs of spaces and control characters made one space, at most
/// `max_length` characters (`cleanDiscoveredText`).
fn clean_discovered_text(value: Option<&Value>, max_length: usize) -> Option<String> {
    let input = js_prefix(value?.as_str()?, MAX_INPUT_SCAN_LENGTH);
    let mut cleaned = String::new();
    let mut last_was_space = true;
    for character in input.chars() {
        let is_space = matches!(character, '\u{0}'..='\u{20}' | '\u{7f}'..='\u{9f}');
        if is_space {
            if !last_was_space {
                cleaned.push(' ');
            }
            last_was_space = true;
            continue;
        }
        cleaned.push(character);
        last_was_space = false;
    }
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    Some(match js_length(cleaned) > max_length {
        true => js_prefix(cleaned, max_length).trim().to_string(),
        false => cleaned.to_string(),
    })
}

/// What a device says about the Meraki appliance it may be (`DeviceApplianceIdentity`): the
/// serial number on it, and what Meraki's record of it says when Inventory matched one to it.
/// "" for anything it does not have.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct DeviceIdentity {
    pub(super) serial_number: String,
    pub(super) controller_serial: String,
    pub(super) controller_name: String,
    pub(super) controller_network_name: String,
    pub(super) controller_product_type: String,
}

impl DeviceIdentity {
    /// The identity of a `NetworkDevice` row (`toDeviceIdentity`): its `serialNumber`, and the
    /// controller reading of its `discoveredDetails`, which counts only when a network
    /// controller connection recorded it.
    pub(super) fn of(device: Option<&Row>) -> Self {
        let Some(device) = device else {
            return Self::default();
        };
        let values = object(device.get("discoveredDetails"))
            .and_then(|details| object(details.get("controller")))
            .and_then(|reading| controller_values(&reading))
            .unwrap_or_default();
        let value = |field: &str| values.get(field).cloned().unwrap_or_default();
        Self {
            serial_number: serial_key(device.get("serialNumber")),
            controller_serial: serial_key(
                values
                    .get("serialNumber")
                    .map(|serial| json!(serial))
                    .as_ref(),
            ),
            controller_name: value("name"),
            controller_network_name: value("networkName"),
            controller_product_type: value("productType"),
        }
    }

    /// A device Meraki says is a switch, an access point, a camera... (`isOtherKindOfDevice`).
    pub(super) fn is_other_kind_of_device(&self) -> bool {
        !self.controller_product_type.is_empty()
            && self.controller_product_type != APPLIANCE_PRODUCT_TYPE
    }

    /// The serial numbers it may be known by, without repeats.
    pub(super) fn serials(&self) -> Vec<String> {
        let mut serials = Vec::new();
        for serial in [&self.serial_number, &self.controller_serial] {
            if !serial.is_empty() && !serials.contains(serial) {
                serials.push(serial.clone());
            }
        }
        serials
    }
}

/// The values of a controller reading of a device (`buildControllerReading`), as far as an
/// appliance is told by them: none unless Meraki's connection read it.
fn controller_values(reading: &Row) -> Option<BTreeMap<String, String>> {
    if reading.get("provider").and_then(Value::as_str) != Some("meraki") {
        return None;
    }
    let read_by = object(reading.get("readBy"))?;
    if read_by.get("type").and_then(Value::as_str) != Some("networkController")
        || clean_discovered_text(read_by.get("id"), MAX_DISCOVERY_READER_ID_LENGTH).is_none()
    {
        return None;
    }
    let read_at = reading.get("readAt").and_then(Value::as_str)?;
    parse_datetime_value(&json!(read_at.trim())).ok()?;
    let values = object(reading.get("values"))?;
    let mut read = BTreeMap::new();
    for (field, max_length) in [("name", 100), ("serialNumber", 100), ("networkName", 100)] {
        if let Some(value) = clean_discovered_text(values.get(field), max_length) {
            read.insert(field.to_string(), value);
        }
    }
    if let Some(product_type) = clean_discovered_text(values.get("productType"), 32)
        .filter(|product_type| PRODUCT_TYPES.contains(&product_type.as_str()))
    {
        read.insert("productType".to_string(), product_type);
    }
    Some(read)
}

/// An appliance the project's connections reported uplink traffic of
/// (`NetworkTrafficUsageApplianceRow`), as far as a device's page reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct KnownAppliance {
    pub(super) serial: String,
    pub(super) name: String,
    pub(super) controller_network_name: String,
}

/// The busiest uplink of a device's page, as far as it says which appliance the device is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct UplinkAppliance {
    pub(super) device_serial: String,
    pub(super) device_name: String,
    pub(super) controller_network_name: String,
}

/// Which appliance a device is, from what is known of it (`getDeviceAppliance`):
/// - traffic filed under it: the appliance its busiest uplink is of, or else the one its serial
///   number or Meraki's record names: linked;
/// - none filed: an appliance the connections reported lately whose serial number the device
///   holds, or Meraki's record names: linked, its traffic to come; else unlinked, unless Meraki
///   says the device is another kind of box, or the device has a serial number of its own that
///   no connection reported (a link, which writes the appliance's, would be refused there).
///
/// Linked by its serial number when the serial number on the device is the appliance's: what
/// Unlink takes off.
pub(super) fn device_appliance(
    identity: &DeviceIdentity,
    has_filed_traffic: bool,
    uplinks: &[UplinkAppliance],
    known: &[KnownAppliance],
) -> Option<Value> {
    let linked = |serial: &str, name: &str, network_name: &str| -> Value {
        let serial = serial_key(Some(&json!(serial)));
        let mut appliance = Map::new();
        appliance.insert("status".into(), json!("linked"));
        if !serial.is_empty() {
            appliance.insert("serial".into(), json!(serial));
        }
        if !name.is_empty() {
            appliance.insert("name".into(), json!(name));
        }
        if !network_name.is_empty() {
            appliance.insert("controllerNetworkName".into(), json!(network_name));
        }
        appliance.insert(
            "isLinkedBySerialNumber".into(),
            json!(!serial.is_empty() && identity.serial_number == serial),
        );
        Value::Object(appliance)
    };

    if has_filed_traffic {
        if let Some(uplink) = uplinks
            .iter()
            .find(|uplink| !uplink.device_serial.is_empty())
        {
            return Some(linked(
                &uplink.device_serial,
                &uplink.device_name,
                &uplink.controller_network_name,
            ));
        }
        let serial = match identity.serial_number.is_empty() {
            true => &identity.controller_serial,
            false => &identity.serial_number,
        };
        return Some(linked(
            serial,
            &identity.controller_name,
            &identity.controller_network_name,
        ));
    }

    if identity.is_other_kind_of_device() {
        return None;
    }
    let by_key: BTreeMap<String, &KnownAppliance> = known
        .iter()
        .map(|appliance| (serial_key(Some(&json!(appliance.serial))), appliance))
        .collect();
    let found = [&identity.serial_number, &identity.controller_serial]
        .into_iter()
        .filter(|serial| !serial.is_empty())
        .find_map(|serial| by_key.get(serial.as_str()));
    if let Some(appliance) = found {
        return Some(linked(
            &appliance.serial,
            &appliance.name,
            &appliance.controller_network_name,
        ));
    }
    if !identity.serial_number.is_empty() {
        return None;
    }
    Some(json!({ "status": "unlinked" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        parse_datetime_value(&json!(text)).unwrap_or_default()
    }

    fn connection(fields: Value) -> Row {
        let mut row = json!({
            "_id": "c0000000-0000-4000-8000-000000000001",
            "name": "Meraki HQ",
            "provider": "meraki",
            "isEnabled": true,
            "createdAt": "2026-12-01T00:00:00.000Z",
            "config": { "organizationId": "123", "organizationName": "Acme", "readIntervalInMinutes": 5, "apiKey": "never shown" },
        });
        if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
            for (key, value) in fields {
                row.insert(key.clone(), value.clone());
            }
        }
        row.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_connection_s_status_as_the_page_says_it() {
        let now = at("2026-12-17T12:00:00Z");
        let status = |fields: Value| PageConnection::of(&connection(fields), now).status;
        assert_eq!(status(json!({ "isEnabled": false })), ConnectionStatus::Off);
        assert_eq!(status(json!({})), ConnectionStatus::Stale);
        assert_eq!(
            status(json!({ "createdAt": "2026-12-17T11:59:00Z" })),
            ConnectionStatus::Waiting
        );
        assert_eq!(
            status(
                json!({ "lastPulledAt": "2026-12-17T11:58:00Z", "lastSuccessfulPullAt": "2026-12-17T11:58:00Z" })
            ),
            ConnectionStatus::Healthy
        );
        assert_eq!(
            status(
                json!({ "lastPulledAt": "2026-12-17T11:58:00Z", "lastSuccessfulPullAt": "2026-12-17T11:50:00Z", "lastError": "401" })
            ),
            ConnectionStatus::Failing
        );
        // An error from before the last read that worked is past.
        assert_eq!(
            status(
                json!({ "lastPulledAt": "2026-12-17T11:58:00Z", "lastSuccessfulPullAt": "2026-12-17T11:58:00Z", "lastError": "401" })
            ),
            ConnectionStatus::Healthy
        );
        // 30 minutes at least, or three reads and ten minutes.
        assert_eq!(
            status(
                json!({ "lastPulledAt": "2026-12-17T11:20:00Z", "lastSuccessfulPullAt": "2026-12-17T11:20:00Z" })
            ),
            ConnectionStatus::Stale
        );
        assert_eq!(
            status(
                json!({ "lastPulledAt": "2026-12-17T11:58:00Z", "lastSuccessfulPullAt": "2026-12-17T11:58:00Z", "lastPullResult": { "status": "partial", "warnings": ["", "Traffic analysis is off in Lab"] } })
            ),
            ConnectionStatus::Partial
        );
    }

    #[test]
    fn a_connection_says_how_it_is_doing_and_never_its_key() {
        let now = at("2026-12-17T12:00:00Z");
        let page = PageConnection::of(
            &connection(json!({
                "lastPulledAt": "2026-12-17T11:58:00Z",
                "lastSuccessfulPullAt": "2026-12-17T11:58:00Z",
                "config": { "organizationName": "Acme\u{0007}Corp", "readIntervalInMinutes": "15", "apiKey": "never shown" },
                "lastPullResult": { "status": "partial", "organizationName": "", "warnings": ["Traffic analysis is off in Lab", "second"] },
            })),
            now,
        );
        assert_eq!(
            page.to_json(),
            json!({
                "id": "c0000000-0000-4000-8000-000000000001",
                "name": "Meraki HQ",
                "provider": "meraki",
                "organizationName": "Acme Corp",
                "status": "partial",
                "readIntervalInMinutes": 15,
                "lastPulledAt": "2026-12-17T11:58:00.000Z",
                "lastSuccessfulPullAt": "2026-12-17T11:58:00.000Z",
                "warning": "Traffic analysis is off in Lab",
            })
        );
        assert!(!page.to_json().to_string().contains("never shown"));
        // A read interval that is none of the five is the default.
        let odd = PageConnection::of(
            &connection(json!({ "config": { "readIntervalInMinutes": 7 } })),
            now,
        );
        assert_eq!(odd.to_json()["readIntervalInMinutes"], json!(5));
    }

    fn page_connection(
        status: ConnectionStatus,
        id: &str,
        newest_read: Option<&str>,
    ) -> PageConnection {
        PageConnection {
            id: id.to_string(),
            status,
            newest_uplink_at: newest_read.map(at),
            json: Value::Null,
        }
    }

    #[test]
    fn how_far_a_page_s_uplinks_were_read() {
        let ends = BTreeMap::from([
            ("a".to_string(), at("2026-12-17T11:40:00Z")),
            ("b".to_string(), at("2026-12-17T11:50:00Z")),
            ("c".to_string(), at("2026-12-17T11:30:00Z")),
        ]);
        // A page whose traffic stopped was still read, up to the last read.
        let one = [page_connection(
            ConnectionStatus::Healthy,
            "a",
            Some("2026-12-17T11:55:00Z"),
        )];
        assert_eq!(
            uplinks_read_to(&one, &ends).as_deref(),
            Some("2026-12-17T11:55:00.000Z")
        );
        // Of several still reading, as far as all of them have got.
        let both = [
            page_connection(ConnectionStatus::Healthy, "a", Some("2026-12-17T11:55:00Z")),
            page_connection(ConnectionStatus::Partial, "b", None),
        ];
        assert_eq!(
            uplinks_read_to(&both, &ends).as_deref(),
            Some("2026-12-17T11:50:00.000Z")
        );
        // One that stopped holds nothing back; when all stopped, as far as the newest did.
        let stopped = [
            page_connection(ConnectionStatus::Healthy, "c", None),
            page_connection(ConnectionStatus::Failing, "b", None),
        ];
        assert_eq!(
            uplinks_read_to(&stopped, &ends).as_deref(),
            Some("2026-12-17T11:30:00.000Z")
        );
        let all_stopped = [
            page_connection(ConnectionStatus::Stale, "a", None),
            page_connection(ConnectionStatus::Failing, "b", None),
        ];
        assert_eq!(
            uplinks_read_to(&all_stopped, &ends).as_deref(),
            Some("2026-12-17T11:50:00.000Z")
        );
        // A row newer than what the read recorded wins.
        let behind = [page_connection(
            ConnectionStatus::Healthy,
            "b",
            Some("2026-12-17T11:00:00Z"),
        )];
        assert_eq!(
            uplinks_read_to(&behind, &ends).as_deref(),
            Some("2026-12-17T11:50:00.000Z")
        );
        // None of whose uplinks are on the page: nothing to say.
        let elsewhere = [page_connection(ConnectionStatus::Healthy, "z", None)];
        assert_eq!(uplinks_read_to(&elsewhere, &ends), None);
    }

    fn device(serial: Option<&str>, reading: Value) -> Row {
        json!({ "_id": "d", "serialNumber": serial, "discoveredDetails": { "controller": reading } })
            .as_object()
            .cloned()
            .unwrap_or_default()
    }

    fn meraki_reading(values: Value) -> Value {
        json!({
            "provider": "meraki",
            "readBy": { "type": "networkController", "id": "c0000000-0000-4000-8000-000000000001", "name": "Meraki HQ" },
            "readAt": "2026-12-17T11:00:00.000Z",
            "values": values,
        })
    }

    #[test]
    fn what_a_device_says_about_the_appliance_it_may_be() {
        let identity = DeviceIdentity::of(Some(&device(
            Some(" q2xx-aaaa-0001 "),
            meraki_reading(
                json!({ "serialNumber": "q2xx-bbbb-0002", "name": "Branch  MX", "networkName": "Branch", "productType": "appliance" }),
            ),
        )));
        assert_eq!(
            identity,
            DeviceIdentity {
                serial_number: "Q2XX-AAAA-0001".into(),
                controller_serial: "Q2XX-BBBB-0002".into(),
                controller_name: "Branch MX".into(),
                controller_network_name: "Branch".into(),
                controller_product_type: "appliance".into(),
            }
        );
        assert_eq!(identity.serials(), vec!["Q2XX-AAAA-0001", "Q2XX-BBBB-0002"]);
        // A reading no connection recorded, or garbage, says nothing.
        let by_hand = meraki_reading(json!({ "name": "MX" }));
        let mut probe_read = by_hand.clone();
        probe_read["readBy"]["type"] = json!("probe");
        assert_eq!(
            DeviceIdentity::of(Some(&device(None, probe_read))),
            DeviceIdentity::default()
        );
        assert_eq!(
            DeviceIdentity::of(Some(&device(None, json!("garbage")))),
            DeviceIdentity::default()
        );
        assert_eq!(
            DeviceIdentity::of(Some(&device(
                None,
                meraki_reading(json!({ "productType": "toaster" }))
            )))
            .controller_product_type,
            ""
        );
        assert_eq!(DeviceIdentity::of(None), DeviceIdentity::default());
    }

    #[test]
    fn which_appliance_a_device_is() {
        let uplink = UplinkAppliance {
            device_serial: "Q2XX-AAAA-0001".into(),
            device_name: "Branch MX".into(),
            controller_network_name: "Branch".into(),
        };
        let with_serial = DeviceIdentity {
            serial_number: "Q2XX-AAAA-0001".into(),
            ..DeviceIdentity::default()
        };
        // Traffic filed under it: its busiest uplink's appliance, linked by the serial on it.
        assert_eq!(
            device_appliance(&with_serial, true, std::slice::from_ref(&uplink), &[]),
            Some(
                json!({ "status": "linked", "serial": "Q2XX-AAAA-0001", "name": "Branch MX", "controllerNetworkName": "Branch", "isLinkedBySerialNumber": true })
            )
        );
        // Matched another way: linked, with nothing for Unlink to take off.
        assert_eq!(
            device_appliance(&DeviceIdentity::default(), true, &[uplink], &[])
                .map(|appliance| appliance["isLinkedBySerialNumber"].clone()),
            Some(json!(false))
        );
        // Filed traffic but no uplink in the range: what its serial or Meraki's record says.
        let recorded = DeviceIdentity {
            controller_serial: "Q2XX-BBBB-0002".into(),
            controller_name: "Lab MX".into(),
            ..DeviceIdentity::default()
        };
        assert_eq!(
            device_appliance(&recorded, true, &[], &[]),
            Some(
                json!({ "status": "linked", "serial": "Q2XX-BBBB-0002", "name": "Lab MX", "isLinkedBySerialNumber": false })
            )
        );
        // Nothing filed, its serial an appliance reported lately: linked, its traffic to come.
        let known = [KnownAppliance {
            serial: "q2xx-aaaa-0001".into(),
            name: "Branch MX".into(),
            controller_network_name: "Branch".into(),
        }];
        assert_eq!(
            device_appliance(&with_serial, false, &[], &known)
                .map(|appliance| appliance["status"].clone()),
            Some(json!("linked"))
        );
        // Nothing filed, nothing known, no serial: offered to link.
        assert_eq!(
            device_appliance(&DeviceIdentity::default(), false, &[], &[]),
            Some(json!({ "status": "unlinked" }))
        );
        // A serial of its own that no connection reported: no Meraki side.
        assert_eq!(device_appliance(&with_serial, false, &[], &[]), None);
        // Meraki's record alone, no serial on the device: still offered.
        assert_eq!(
            device_appliance(&recorded, false, &[], &[]),
            Some(json!({ "status": "unlinked" }))
        );
        // Meraki says it is a switch: no Meraki side at all.
        let switch = DeviceIdentity {
            controller_product_type: "switch".into(),
            ..DeviceIdentity::default()
        };
        assert_eq!(device_appliance(&switch, false, &[], &[]), None);
    }
}
