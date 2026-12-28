//! What Meraki's answers say about traffic, as the records OneUptime stores
//! (Node's `Meraki/MerakiUsageRecords` and `NetworkTrafficUsageRows`).
//!
//! A read asks Meraki about windows of time and gets, for each, the bytes each uplink moved,
//! how lossy and slow each uplink was, what each network's applications used and what each of
//! its clients used. Every answer is read without trusting it: text is cleaned and cut to its
//! column, a number that is no number is nothing, and a network's busiest applications and
//! clients are kept with the rest summed into one row, so the totals stay true.

use super::meraki::{meraki_text, ControllerDevice};
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, generate_time_ordered_id,
};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Meraki gives applications' and clients' usage in kibibytes (`KIBIBYTE`).
const KIBIBYTE: f64 = 1024.0;
/// The applications kept per network and window (`MAX_APPLICATION_ROWS`).
pub const MAX_APPLICATION_ROWS: usize = 500;
/// The clients kept per network and window (`MAX_CLIENT_ROWS`).
pub const MAX_CLIENT_ROWS: usize = 200;
const MAX_LOSS_PERCENT: f64 = 100.0;
const MAX_LATENCY_MS: f64 = 600_000.0;
/// The largest whole number JavaScript keeps exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
/// Rows in one insert, at most - but never part of a window (`MAX_ROWS_PER_INSERT`).
pub const MAX_ROWS_PER_INSERT: usize = 5000;

/// The lengths of what a record keeps (`TEXT_LIMITS`).
pub mod limits {
    /// A network's id.
    pub const NETWORK_ID: usize = 64;
    /// A network's name.
    pub const NETWORK_NAME: usize = 128;
    /// A serial number.
    pub const SERIAL: usize = 32;
    /// An uplink's name.
    pub const INTERFACE_NAME: usize = 32;
    /// An application's name.
    pub const APPLICATION: usize = 128;
    /// Where the traffic went.
    pub const DESTINATION: usize = 253;
    /// A protocol.
    pub const PROTOCOL: usize = 16;
    /// What tells a client apart.
    pub const CLIENT_KEY: usize = 64;
    /// A client's name.
    pub const CLIENT_NAME: usize = 128;
    /// A client's address.
    pub const CLIENT_IP: usize = 45;
    /// A client's MAC.
    pub const CLIENT_MAC: usize = 17;
    /// Who made a client.
    pub const MANUFACTURER: usize = 64;
}

/// What a record measures (`NetworkTrafficUsageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsageKind {
    /// The bytes an uplink moved.
    Uplink,
    /// An uplink's loss and latency.
    UplinkHealth,
    /// What an application used in a network.
    Application,
    /// What a client used in a network.
    Client,
}

impl UsageKind {
    /// As the table keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Uplink => "uplink",
            Self::UplinkHealth => "uplinkHealth",
            Self::Application => "application",
            Self::Client => "client",
        }
    }

    /// `isUplinkUsageKind`: read for the whole organization at once, not network by network.
    pub fn is_uplink(self) -> bool {
        matches!(self, Self::Uplink | Self::UplinkHealth)
    }
}

/// One figure for one window (`NetworkTrafficUsageRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecord {
    /// What it measures.
    pub kind: UsageKind,
    /// The Meraki network.
    pub controller_network_id: String,
    /// Its name.
    pub controller_network_name: String,
    /// The appliance whose uplink it is.
    pub device_serial: String,
    /// That appliance's name.
    pub device_name: String,
    /// The uplink (`wan1`).
    pub interface_name: String,
    /// The application.
    pub application: String,
    /// Where its traffic went.
    pub destination: String,
    /// Its protocol, upper case.
    pub protocol: String,
    /// Its port, 0 for none.
    pub port: u64,
    /// What tells the client apart.
    pub client_key: String,
    /// Its name.
    pub client_name: String,
    /// Its address.
    pub client_ip: String,
    /// Its MAC, lower case.
    pub client_mac: String,
    /// Who made it.
    pub client_manufacturer: String,
    /// Bytes sent.
    pub sent_octets: f64,
    /// Bytes received.
    pub received_octets: f64,
    /// Flows.
    pub flows: f64,
    /// Clients that used the application.
    pub clients: u64,
    /// An uplink's average loss.
    pub loss_percent: Option<f64>,
    /// An uplink's average latency.
    pub latency_ms: Option<f64>,
    /// The window's start.
    pub window_start: DateTime<Utc>,
    /// The window's end.
    pub window_end: DateTime<Utc>,
}

/// The window an answer covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// Where it starts.
    pub start: DateTime<Utc>,
    /// Where it ends.
    pub end: DateTime<Utc>,
}

/// A window of a kind a read took (`NetworkTrafficUsageWindowKey`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WindowKey {
    kind: UsageKind,
    controller_network_id: String,
    start_ms: i64,
}

impl WindowKey {
    /// `getWindowKey`: an uplink kind's windows are the organization's, whatever network is
    /// named.
    pub fn new(kind: UsageKind, controller_network_id: &str, start: DateTime<Utc>) -> Self {
        Self {
            kind,
            controller_network_id: if kind.is_uplink() {
                String::new()
            } else {
                controller_network_id.to_string()
            },
            start_ms: start.timestamp_millis(),
        }
    }

    /// The window's start, in milliseconds.
    pub fn start_ms(&self) -> i64 {
        self.start_ms
    }
}

/// `Number(value)` of a number or of text that holds one; `None` for anything else.
fn read_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse().ok(),
        _ => None,
    }
    .filter(|number: &f64| number.is_finite())
}

/// `readOctets`: bytes, in whole numbers; nothing for what is no positive number.
fn read_octets(value: Option<&Value>, multiplier: f64) -> f64 {
    match read_number(value) {
        Some(number) if number > 0.0 => (number * multiplier).round().min(MAX_SAFE_INTEGER),
        _ => 0.0,
    }
}

/// `readMeasurement`: a figure of 0 or more, at most `max`; `None` for none.
fn read_measurement(value: Option<&Value>, max: f64) -> Option<f64> {
    read_number(value)
        .filter(|number| *number >= 0.0)
        .map(|number| number.min(max))
}

/// `readCount`: a whole number of 0 or more, at most `max`.
fn read_count(value: Option<&Value>, max: f64) -> f64 {
    match read_number(value) {
        Some(number) if number > 0.0 => number.floor().min(max),
        _ => 0.0,
    }
}

/// `cleanMac`: a MAC as Meraki spells it, lower case.
pub fn clean_mac(value: Option<&Value>) -> String {
    meraki_text(value, limits::CLIENT_MAC).to_lowercase()
}

/// `cleanSerial`: a serial number, upper case.
pub fn clean_serial(value: Option<&Value>) -> String {
    meraki_text(value, limits::SERIAL).to_uppercase()
}

fn empty_record(
    kind: UsageKind,
    network_id: &str,
    network_name: &str,
    window: Window,
) -> UsageRecord {
    UsageRecord {
        kind,
        controller_network_id: network_id.to_string(),
        controller_network_name: network_name.to_string(),
        device_serial: String::new(),
        device_name: String::new(),
        interface_name: String::new(),
        application: String::new(),
        destination: String::new(),
        protocol: String::new(),
        port: 0,
        client_key: String::new(),
        client_name: String::new(),
        client_ip: String::new(),
        client_mac: String::new(),
        client_manufacturer: String::new(),
        sent_octets: 0.0,
        received_octets: 0.0,
        flows: 0.0,
        clients: 0,
        loss_percent: None,
        latency_ms: None,
        window_start: window.start,
        window_end: window.end,
    }
}

/// `getMerakiAppliances`: the organization's MX and Z appliances, whose uplinks are read.
pub fn appliances_of(devices: &[ControllerDevice]) -> Vec<ControllerDevice> {
    devices
        .iter()
        .filter(|device| device.product_type == "appliance")
        .cloned()
        .collect()
}

/// The names the appliances go by, by serial.
fn names_by_serial(appliances: &[ControllerDevice]) -> HashMap<&str, &str> {
    appliances
        .iter()
        .map(|appliance| (appliance.serial.as_str(), appliance.name.as_str()))
        .collect()
}

/// `buildUplinkRecords`: the bytes each uplink moved, from
/// `/appliance/uplinks/usage/byNetwork`. One that moved none is left out.
pub fn uplink_records(
    answer: &[Value],
    appliances: &[ControllerDevice],
    network_names: &HashMap<String, String>,
    window: Window,
) -> Vec<UsageRecord> {
    let names = names_by_serial(appliances);
    let mut records = Vec::new();
    for network in answer.iter().filter_map(Value::as_object) {
        let network_id = meraki_text(network.get("networkId"), limits::NETWORK_ID);
        if network_id.is_empty() {
            continue;
        }
        let said = meraki_text(network.get("name"), limits::NETWORK_NAME);
        let network_name = if said.is_empty() {
            network_names.get(&network_id).cloned().unwrap_or_default()
        } else {
            said
        };
        let uplinks = network.get("byUplink").and_then(Value::as_array);
        for uplink in uplinks.into_iter().flatten().filter_map(Value::as_object) {
            let sent = read_octets(uplink.get("sent"), 1.0);
            let received = read_octets(uplink.get("received"), 1.0);
            if sent == 0.0 && received == 0.0 {
                continue;
            }
            let serial = clean_serial(uplink.get("serial"));
            let interface = meraki_text(uplink.get("interface"), limits::INTERFACE_NAME);
            let mut record = empty_record(UsageKind::Uplink, &network_id, &network_name, window);
            record.device_name = names.get(serial.as_str()).unwrap_or(&"").to_string();
            record.device_serial = serial;
            record.interface_name = uplink_name(interface);
            record.sent_octets = sent;
            record.received_octets = received;
            records.push(record);
        }
    }
    records
}

/// An uplink Meraki does not name is `uplink`.
fn uplink_name(said: String) -> String {
    if said.is_empty() {
        "uplink".to_string()
    } else {
        said
    }
}

#[derive(Default)]
struct HealthSamples {
    network_id: String,
    serial: String,
    interface_name: String,
    loss: (f64, u32),
    latency: (f64, u32),
}

/// `buildUplinkHealthRecords`: each uplink's average loss and latency over the window, from
/// `/devices/uplinksLossAndLatency`. One with no sample of either is left out.
pub fn uplink_health_records(
    answer: &[Value],
    appliances: &[ControllerDevice],
    network_names: &HashMap<String, String>,
    window: Window,
) -> Vec<UsageRecord> {
    let names = names_by_serial(appliances);
    // In the order Meraki names them.
    let mut uplinks: Vec<HealthSamples> = Vec::new();
    for row in answer.iter().filter_map(Value::as_object) {
        let network_id = meraki_text(row.get("networkId"), limits::NETWORK_ID);
        let serial = clean_serial(row.get("serial"));
        let Some(samples) = row.get("timeSeries").and_then(Value::as_array) else {
            continue;
        };
        if network_id.is_empty() || serial.is_empty() {
            continue;
        }
        let interface_name = uplink_name(meraki_text(row.get("uplink"), limits::INTERFACE_NAME));
        let held = uplinks.iter().position(|uplink| {
            uplink.network_id == network_id
                && uplink.serial == serial
                && uplink.interface_name == interface_name
        });
        let index = held.unwrap_or_else(|| {
            uplinks.push(HealthSamples {
                network_id,
                serial,
                interface_name,
                ..HealthSamples::default()
            });
            uplinks.len() - 1
        });
        let Some(uplink) = uplinks.get_mut(index) else {
            continue;
        };
        for sample in samples.iter().filter_map(Value::as_object) {
            if let Some(loss) = read_measurement(sample.get("lossPercent"), MAX_LOSS_PERCENT) {
                uplink.loss.0 += loss;
                uplink.loss.1 += 1;
            }
            if let Some(latency) = read_measurement(sample.get("latencyMs"), MAX_LATENCY_MS) {
                uplink.latency.0 += latency;
                uplink.latency.1 += 1;
            }
        }
    }
    let average = |(total, count): (f64, u32)| (count > 0).then(|| total / f64::from(count.max(1)));
    uplinks
        .into_iter()
        .filter(|uplink| uplink.loss.1 > 0 || uplink.latency.1 > 0)
        .map(|uplink| {
            let network_name = network_names
                .get(&uplink.network_id)
                .map_or("", String::as_str);
            let mut record = empty_record(
                UsageKind::UplinkHealth,
                &uplink.network_id,
                network_name,
                window,
            );
            record.device_name = names.get(uplink.serial.as_str()).unwrap_or(&"").to_string();
            record.device_serial = uplink.serial;
            record.interface_name = uplink.interface_name;
            record.loss_percent = average(uplink.loss);
            record.latency_ms = average(uplink.latency);
            record
        })
        .collect()
}

/// `buildApplicationRecords`: what each application used in a network, from
/// `/networks/{id}/traffic`.
pub fn application_records(
    answer: &[Value],
    network_id: &str,
    network_name: &str,
    window: Window,
) -> Vec<UsageRecord> {
    let mut records = Vec::new();
    for row in answer.iter().filter_map(Value::as_object) {
        let sent = read_octets(row.get("sent"), KIBIBYTE);
        let received = read_octets(row.get("recv"), KIBIBYTE);
        let flows = read_count(row.get("flows"), MAX_SAFE_INTEGER);
        if sent == 0.0 && received == 0.0 && flows == 0.0 {
            continue;
        }
        let mut record = empty_record(UsageKind::Application, network_id, network_name, window);
        let application = meraki_text(row.get("application"), limits::APPLICATION);
        record.application = if application.is_empty() {
            meraki_text(row.get("destination"), limits::APPLICATION)
        } else {
            application
        };
        record.destination = meraki_text(row.get("destination"), limits::DESTINATION);
        record.protocol = meraki_text(row.get("protocol"), limits::PROTOCOL).to_uppercase();
        record.port = read_count(row.get("port"), 65_535.0) as u64;
        record.sent_octets = sent;
        record.received_octets = received;
        record.flows = flows;
        record.clients = read_count(row.get("numClients"), 2_147_483_647.0) as u64;
        records.push(record);
    }
    cap_records(records, MAX_APPLICATION_ROWS)
}

/// `buildClientRecords`: what each client used in a network, from `/networks/{id}/clients`.
pub fn client_records(
    answer: &[Value],
    network_id: &str,
    network_name: &str,
    window: Window,
) -> Vec<UsageRecord> {
    let mut records = Vec::new();
    for client in answer.iter().filter_map(Value::as_object) {
        let usage = client.get("usage").and_then(Value::as_object);
        let sent = read_octets(usage.and_then(|usage| usage.get("sent")), KIBIBYTE);
        let received = read_octets(usage.and_then(|usage| usage.get("recv")), KIBIBYTE);
        if sent == 0.0 && received == 0.0 {
            continue;
        }
        let mut record = empty_record(UsageKind::Client, network_id, network_name, window);
        record.client_mac = clean_mac(client.get("mac"));
        record.client_ip = meraki_text(client.get("ip"), limits::CLIENT_IP);
        record.client_key = [
            meraki_text(client.get("id"), limits::CLIENT_KEY),
            record.client_mac.clone(),
            record.client_ip.clone(),
        ]
        .into_iter()
        .find(|key| !key.is_empty())
        .unwrap_or_default();
        record.client_name = meraki_text(client.get("description"), limits::CLIENT_NAME);
        record.client_manufacturer = meraki_text(client.get("manufacturer"), limits::MANUFACTURER);
        record.sent_octets = sent;
        record.received_octets = received;
        records.push(record);
    }
    cap_records(records, MAX_CLIENT_ROWS)
}

/// `capRecords`: the `limit` busiest as they are and the rest summed into one that names
/// nothing, so a window's total is what Meraki said.
fn cap_records(mut records: Vec<UsageRecord>, limit: usize) -> Vec<UsageRecord> {
    if records.len() <= limit {
        return records;
    }
    let bytes = |record: &UsageRecord| record.sent_octets + record.received_octets;
    records.sort_by(|a, b| {
        bytes(b)
            .total_cmp(&bytes(a))
            .then_with(|| b.flows.total_cmp(&a.flows))
    });
    let rest = records.split_off(limit);
    let Some(first) = rest.first() else {
        return records;
    };
    let mut summed = empty_record(
        first.kind,
        &first.controller_network_id,
        &first.controller_network_name,
        Window {
            start: first.window_start,
            end: first.window_end,
        },
    );
    let total = |figure: fn(&UsageRecord) -> f64| {
        rest.iter().map(figure).sum::<f64>().min(MAX_SAFE_INTEGER)
    };
    summed.sent_octets = total(|record| record.sent_octets);
    summed.received_octets = total(|record| record.received_octets);
    if summed.kind == UsageKind::Application {
        summed.flows = total(|record| record.flows);
    }
    records.push(summed);
    records
}

/// Which device here each appliance is (`NetworkControllerDeviceMatches`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceMatches {
    /// By the appliance's serial.
    pub by_serial: HashMap<String, Uuid>,
    /// By Meraki network: its first appliance that is a device here.
    pub by_network: HashMap<String, Uuid>,
}

/// Whose rows are written, and when.
#[derive(Debug, Clone, Copy)]
pub struct RowOwner {
    /// The project.
    pub project_id: Uuid,
    /// The connection that read them.
    pub connection_id: Uuid,
    /// When the read began.
    pub ingested_at: DateTime<Utc>,
}

/// `toUsageRow`: a record in the table's shape. Traffic of an appliance that is no device here
/// yet is filed under the project's id, and refiled once it is one.
pub fn usage_row(record: &UsageRecord, owner: RowOwner, matches: &DeviceMatches) -> Value {
    let device = if record.kind.is_uplink() {
        matches.by_serial.get(&record.device_serial)
    } else {
        matches.by_network.get(&record.controller_network_id)
    };
    let mut row = Map::new();
    let mut put = |column: &str, value: Value| {
        row.insert(column.to_string(), value);
    };
    put("_id", json!(generate_time_ordered_id(owner.ingested_at)));
    put(
        "createdAt",
        json!(format_clickhouse_datetime(owner.ingested_at)),
    );
    put("projectId", json!(owner.project_id.to_string()));
    put(
        "networkDeviceId",
        json!(device.unwrap_or(&owner.project_id).to_string()),
    );
    put("connectionId", json!(owner.connection_id.to_string()));
    put("kind", json!(record.kind.as_str()));
    put("controllerNetworkId", json!(record.controller_network_id));
    put(
        "controllerNetworkName",
        json!(record.controller_network_name),
    );
    put("deviceSerial", json!(record.device_serial));
    put("deviceName", json!(record.device_name));
    put("interfaceName", json!(record.interface_name));
    put("application", json!(record.application));
    put("destination", json!(record.destination));
    put("protocol", json!(record.protocol));
    put("port", json!(record.port));
    put("clientKey", json!(record.client_key));
    put("clientName", json!(record.client_name));
    put("clientIp", json!(record.client_ip));
    put("clientMac", json!(record.client_mac));
    put("clientManufacturer", json!(record.client_manufacturer));
    put("sentOctets", json!(record.sent_octets as u64));
    put("receivedOctets", json!(record.received_octets as u64));
    put("flows", json!(record.flows as u64));
    put("clients", json!(record.clients));
    put("lossPercent", json!(record.loss_percent));
    put("latencyMs", json!(record.latency_ms));
    put(
        "windowStartAt",
        json!(format_clickhouse_datetime64(record.window_start)),
    );
    put(
        "windowEndAt",
        json!(format_clickhouse_datetime64(record.window_end)),
    );
    put(
        "ingestedAt",
        json!(format_clickhouse_datetime64(owner.ingested_at)),
    );
    Value::Object(row)
}

/// What is written together (`getRecordBatchGroupKey`): a network's applications and clients
/// of a window are one, for they share a cursor.
fn batch_group(record: &UsageRecord) -> (bool, String, i64) {
    let start = record.window_start.timestamp_millis();
    if record.kind.is_uplink() {
        (true, record.kind.as_str().to_string(), start)
    } else {
        (false, record.controller_network_id.clone(), start)
    }
}

/// `toUsageRowBatches`: the rows to insert, a window's always in the same insert, those of a
/// window already stored left out.
pub fn usage_row_batches(
    records: &[UsageRecord],
    stored: &HashSet<WindowKey>,
    owner: RowOwner,
    matches: &DeviceMatches,
) -> Vec<Vec<Value>> {
    let mut order: Vec<(bool, String, i64)> = Vec::new();
    let mut groups: HashMap<(bool, String, i64), Vec<&UsageRecord>> = HashMap::new();
    for record in records {
        let window = WindowKey::new(
            record.kind,
            &record.controller_network_id,
            record.window_start,
        );
        if stored.contains(&window) {
            continue;
        }
        let key = batch_group(record);
        let group = groups.entry(key.clone()).or_default();
        if group.is_empty() {
            order.push(key);
        }
        group.push(record);
    }
    let mut batches: Vec<Vec<Value>> = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    for key in &order {
        let Some(group) = groups.get(key) else {
            continue;
        };
        if !current.is_empty() && current.len() + group.len() > MAX_ROWS_PER_INSERT {
            batches.push(std::mem::take(&mut current));
        }
        current.extend(group.iter().map(|record| usage_row(record, owner, matches)));
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_records_capping_health_and_batching_cover_all_kinds() {
        let now = DateTime::from_timestamp(1_794_830_000, 0).unwrap_or_default();
        let window = Window {
            start: now - chrono::Duration::minutes(15),
            end: now,
        };
        let appliance = ControllerDevice {
            serial: "Q2QN-ABCD-1234".to_string(),
            name: "HQ-MX85".to_string(),
            model: "MX85".to_string(),
            product_type: "appliance".to_string(),
            controller_network_id: "N_100".to_string(),
            ..ControllerDevice::default()
        };
        let switch = ControllerDevice {
            serial: "Q2SW-9999".to_string(),
            product_type: "switch".to_string(),
            ..ControllerDevice::default()
        };
        let appliances = appliances_of(&[appliance.clone(), switch]);
        assert_eq!(appliances.len(), 1);

        let mut net_names = HashMap::new();
        net_names.insert("N_100".to_string(), "Headquarters".to_string());

        // 1. uplink_records
        let uplinks = uplink_records(
            &[
                json!({
                    "networkId": "N_100",
                    "byUplink": [
                        {"serial": "q2qn-abcd-1234", "interface": "wan1", "sent": 1000, "received": 2500},
                        {"serial": "q2qn-abcd-1234", "interface": "", "sent": 0, "received": 0}
                    ]
                }),
                json!({"networkId": ""}),
            ],
            &appliances,
            &net_names,
            window,
        );
        assert_eq!(uplinks.len(), 1);
        assert_eq!(uplinks[0].device_serial, "Q2QN-ABCD-1234");
        assert_eq!(uplinks[0].device_name, "HQ-MX85");
        assert_eq!(uplinks[0].controller_network_name, "Headquarters");

        // 2. uplink_health_records (averages multiple samples + default uplink name)
        let health = uplink_health_records(
            &[
                json!({
                    "networkId": "N_100",
                    "serial": "q2qn-abcd-1234",
                    "uplink": "",
                    "timeSeries": [
                        {"lossPercent": 2.0, "latencyMs": 10.0},
                        {"lossPercent": 4.0, "latencyMs": 20.0}
                    ]
                }),
                json!({
                    "networkId": "N_100",
                    "serial": "q2qn-abcd-1234",
                    "uplink": "",
                    "timeSeries": [{"lossPercent": 6.0, "latencyMs": 30.0}]
                }),
            ],
            &appliances,
            &net_names,
            window,
        );
        assert_eq!(health.len(), 1);
        assert_eq!(health[0].interface_name, "uplink");
        assert_eq!(health[0].loss_percent, Some(4.0));
        assert_eq!(health[0].latency_ms, Some(20.0));

        // 3. application_records + cap_records overflow summing
        let mut raw_apps = Vec::new();
        for i in 0..(MAX_APPLICATION_ROWS + 5) {
            raw_apps.push(json!({
                "application": if i == 0 { "" } else { "HTTPS" },
                "destination": format!("198.51.100.{}", i % 200),
                "protocol": "tcp",
                "port": 443,
                "sent": (i + 1) as f64,
                "recv": (i + 2) as f64,
                "flows": 10,
                "numClients": 3
            }));
        }
        raw_apps.push(json!({"sent": 0, "recv": 0, "flows": 0}));
        let apps = application_records(&raw_apps, "N_100", "Headquarters", window);
        assert_eq!(apps.len(), MAX_APPLICATION_ROWS + 1);
        assert!(apps
            .last()
            .is_some_and(|r| r.application.is_empty() && r.flows > 0.0));

        // 4. client_records + cap_records overflow summing
        let mut raw_clients = Vec::new();
        for i in 0..(MAX_CLIENT_ROWS + 3) {
            raw_clients.push(json!({
                "id": format!("c-{i}"),
                "mac": format!("AA:BB:CC:00:00:{:02X}", i % 250),
                "ip": format!("10.0.1.{}", i % 250),
                "description": format!("Laptop {i}"),
                "manufacturer": "Apple",
                "usage": {"sent": (i + 1) as f64, "recv": 5.0}
            }));
        }
        let clients = client_records(&raw_clients, "N_100", "Headquarters", window);
        assert_eq!(clients.len(), MAX_CLIENT_ROWS + 1);

        // 5. usage_row_batches: skips already-stored windows and maps serial/network to device UUID
        let dev_id = Uuid::new_v4();
        let owner = RowOwner {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            ingested_at: now,
        };
        let mut matches = DeviceMatches::default();
        matches
            .by_serial
            .insert("Q2QN-ABCD-1234".to_string(), dev_id);
        matches.by_network.insert("N_100".to_string(), dev_id);

        let mut stored = HashSet::new();
        stored.insert(WindowKey::new(
            UsageKind::UplinkHealth,
            "N_100",
            window.start,
        ));
        assert_eq!(
            WindowKey::new(UsageKind::Uplink, "N_100", window.start).start_ms(),
            window.start.timestamp_millis()
        );

        let mut all = Vec::new();
        all.extend(uplinks);
        all.extend(health);
        all.extend(apps.into_iter().take(2));
        all.extend(clients.into_iter().take(2));
        let batches = usage_row_batches(&all, &stored, owner, &matches);
        assert!(!batches.is_empty());
        assert_eq!(batches[0][0]["networkDeviceId"], json!(dev_id.to_string()));
        // Stored UplinkHealth was excluded
        assert!(batches
            .iter()
            .flatten()
            .all(|row| row["kind"] != json!(UsageKind::UplinkHealth.as_str())));
    }
}
