//! What a SAN switch says of its Fibre Channel ports beyond the table of ports: what each is
//! for, why one is down, and the errors on its fibre. Brocade and Cisco have tables of their own
//! for it.

use super::port_names::names_of;
use super::table_rows::{NotRead, Row, Rows, TableReads};
use super::*;
use std::collections::BTreeSet;

/// How long the Fibre Channel ports of one poll may take.
const BUDGET: Duration = Duration::from_secs(20);
/// Far more than the largest switch has.
pub(super) const MAX_PORTS: usize = 2048;

/// `ifType` of a Fibre Channel port.
const FIBRE_CHANNEL: u32 = 56;

/// `swFCPortTable`.
pub(super) const BROCADES_PORTS: &str = "1.3.6.1.4.1.1588.2.1.1.1.6.2";
const PHYSICAL_STATE: u32 = 3;
const OPERATIONAL_STATUS: u32 = 4;
const ADMINISTRATIVE_STATUS: u32 = 5;
const LINK_STATE: u32 = 6;
pub(super) const SPECIFIER: u32 = 37;
const TYPE: u32 = 39;

const BROCADES_COUNTERS: [(u32, &str); 4] = [
    (20, "bbCreditZero"),
    (22, "crcErrors"),
    (26, "invalidTransmissionWords"),
    (28, "discards"),
];
const BROCADES_TYPES: [(i64, &str); 7] = [
    (2, "Other"),
    (3, "FL"),
    (4, "F"),
    (5, "E"),
    (6, "G"),
    (7, "EX"),
    (8, "D"),
];
const PHYSICAL_STATES: [(i64, &str); 11] = [
    (1, "No card"),
    (2, "No module"),
    (3, "Laser fault"),
    (4, "No light"),
    (5, "No sync"),
    (7, "Port fault"),
    (8, "Diagnostics fault"),
    (9, "Locking to reference"),
    (10, "Validating"),
    (11, "Invalid module"),
    (14, "No signal detected"),
];
const OPERATIONAL_STATUSES: [(i64, &str); 3] = [(2, "Offline"), (3, "Testing"), (4, "Faulty")];

/// `connUnitPortStatTable` of the Fibre Alliance, which a Brocade switch gives when somebody has
/// turned it on.
const FIBRE_ALLIANCES_STATISTICS: &str = "1.3.6.1.3.94.4.5";
const FIBRE_ALLIANCES_COUNTERS: [(u32, &str); 7] = [
    (8, "bbCreditZero"),
    (28, "discards"),
    (39, "linkFailures"),
    (40, "crcErrors"),
    (41, "invalidTransmissionWords"),
    (43, "lossOfSignal"),
    (44, "lossOfSync"),
];

/// `fcIfTable`.
const CISCOS_PORTS: &str = "1.3.6.1.4.1.9.9.289.1.1.2";
const MODE: u32 = 3;
const CAUSE: u32 = 7;
const CAUSE_IN_WORDS: u32 = 8;

/// `fcIfErrorTable`.
const CISCOS_ERRORS: &str = "1.3.6.1.4.1.9.9.289.1.2.1";
const CISCOS_COUNTERS: [(u32, &str); 10] = [
    (1, "linkFailures"),
    (2, "lossOfSync"),
    (3, "lossOfSignal"),
    (5, "invalidTransmissionWords"),
    (6, "crcErrors"),
    (26, "discards"),
    (28, "bbCreditZero"),
    (35, "timeoutDiscards"),
    (37, "creditLoss"),
    // The same as 28 in 64 bits, where the switch has it.
    (40, "bbCreditZero"),
];
const CISCOS_TYPES: [(i64, &str); 16] = [
    (2, "F"),
    (3, "FL"),
    (4, "E"),
    (5, "Other"),
    (6, "F"),
    (7, "SD"),
    (8, "Other"),
    (9, "N"),
    (10, "NL"),
    (11, "N"),
    (12, "TE"),
    (13, "Other"),
    (15, "Other"),
    (16, "NP"),
    (17, "TF"),
    (18, "TNP"),
];
/// The cause of a port that is not down.
const NO_CAUSE: i64 = 2;
const CISCOS_CAUSES: [(i64, &str); 17] = [
    (3, "Hardware failure"),
    (4, "Loopback diagnostics failure"),
    (5, "Error disabled"),
    (6, "Software failure"),
    (7, "Link failure or not-connected"),
    (8, "Offline"),
    (9, "Non-participating"),
    (10, "Initializing"),
    (11, "VSAN inactive"),
    (12, "Administratively down"),
    (13, "Port channel administratively down"),
    (14, "Suspended by port channel"),
    (24, "Zone merge failure"),
    (25, "VSAN mismatch"),
    (29, "SFP not present"),
    (30, "SFP vendor not supported"),
    (43, "Port channel members down"),
];

/// The ports of a device by their interface. A read that fails gives none: the server works out
/// the errors per second over the longer time at the next poll, not from half a table.
pub(super) async fn read_fibre_channel_ports(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
    sys_object_id: Option<&str>,
    interfaces: &[SnmpInterface],
) -> Result<BTreeMap<u32, SnmpFibreChannelPort>, NotRead> {
    let mut kinds = interfaces.iter().map(|port| port.interface_type);
    if !kinds.any(|kind| kind == Some(FIBRE_CHANNEL)) {
        return Ok(BTreeMap::new());
    }
    let object = sys_object_id.unwrap_or_default();
    let mut reads = TableReads::new(session, config, BUDGET);
    let mut ports = if oid_is_under(object, "1.3.6.1.4.1.1588.2.1.1") {
        read_brocades_ports(&mut reads, interfaces).await?
    } else if oid_is_under(object, "1.3.6.1.4.1.9") {
        read_ciscos_ports(&mut reads).await?
    } else {
        BTreeMap::new()
    };
    ports.retain(|_, port| *port != SnmpFibreChannelPort::default());
    Ok(ports)
}

/// The counters in these columns. Of two columns for the same the later one counts.
fn counters_in(row: &Row, columns: &[(u32, &str)]) -> Option<BTreeMap<String, u64>> {
    let read = |(column, counter): &(u32, &str)| Some((counter.to_string(), row.count(*column)?));
    let counters: BTreeMap<String, u64> = columns.iter().filter_map(read).collect();
    (!counters.is_empty()).then_some(counters)
}

async fn read_brocades_ports(
    reads: &mut TableReads<'_>,
    interfaces: &[SnmpInterface],
) -> Result<BTreeMap<u32, SnmpFibreChannelPort>, NotRead> {
    let mut columns = vec![
        PHYSICAL_STATE,
        OPERATIONAL_STATUS,
        ADMINISTRATIVE_STATUS,
        LINK_STATE,
        SPECIFIER,
        TYPE,
    ];
    columns.extend(BROCADES_COUNTERS.map(|(column, _)| column));
    let rows = reads.columns(BROCADES_PORTS, &columns, MAX_PORTS).await?;
    if rows.is_empty() {
        return Ok(BTreeMap::new());
    }
    let columns = FIBRE_ALLIANCES_COUNTERS.map(|(column, _)| column);
    let statistics = reads.columns_if_any(FIBRE_ALLIANCES_STATISTICS, &columns, MAX_PORTS);
    let statistics = statistics.await?;
    let statistics = of_main_unit(&statistics);

    let rows: BTreeMap<u32, &Row> = rows
        .iter()
        .filter_map(|(index, row)| Some((*index.first()?, row)))
        .collect();
    let specifiers = rows
        .iter()
        .map(|(port, row)| (*port, row.text(SPECIFIER)))
        .collect();
    let mut ports = BTreeMap::new();
    for (port, interface) in interfaces_of_ports(&specifiers, interfaces) {
        let Some(row) = rows.get(&port) else {
            continue;
        };
        let port = SnmpFibreChannelPort {
            port_type: row.word(TYPE, &BROCADES_TYPES).map(str::to_string),
            down_reason: brocades_reason(row).map(str::to_string),
            counters: match statistics.get(&port) {
                Some(statistics) => counters_in(statistics, &FIBRE_ALLIANCES_COUNTERS),
                None => counters_in(row, &BROCADES_COUNTERS),
            },
            rates_per_second: None,
        };
        ports.insert(interface, port);
    }
    Ok(ports)
}

/// Why a Brocade port is not online.
fn brocades_reason(row: &Row) -> Option<&'static str> {
    if row.number(OPERATIONAL_STATUS)? == 1 {
        return None;
    }
    if row.number(ADMINISTRATIVE_STATUS) == Some(2) || row.number(LINK_STATE) == Some(2) {
        return Some("Disabled");
    }
    row.word(PHYSICAL_STATE, &PHYSICAL_STATES)
        .or_else(|| row.word(OPERATIONAL_STATUS, &OPERATIONAL_STATUSES))
}

async fn read_ciscos_ports(
    reads: &mut TableReads<'_>,
) -> Result<BTreeMap<u32, SnmpFibreChannelPort>, NotRead> {
    let columns = CISCOS_COUNTERS.map(|(column, _)| column);
    let errors = reads.columns(CISCOS_ERRORS, &columns, MAX_PORTS).await?;
    // Most of what Cisco makes has no Fibre Channel and stops here.
    if errors.is_empty() {
        return Ok(BTreeMap::new());
    }
    let columns = [MODE, CAUSE, CAUSE_IN_WORDS];
    let states = reads.columns(CISCOS_PORTS, &columns, MAX_PORTS).await?;
    let mut ports: BTreeMap<u32, SnmpFibreChannelPort> = BTreeMap::new();
    for (index, row) in errors.iter() {
        if let [interface] = index[..] {
            let port = ports.entry(interface).or_default();
            port.counters = counters_in(row, &CISCOS_COUNTERS);
        }
    }
    for (index, row) in states.iter() {
        if let [interface] = index[..] {
            let port = ports.entry(interface).or_default();
            port.port_type = row.word(MODE, &CISCOS_TYPES).map(str::to_string);
            port.down_reason = ciscos_reason(row);
        }
    }
    Ok(ports)
}

/// Why a Cisco port is down, in the words of the switch where it has some.
fn ciscos_reason(row: &Row) -> Option<String> {
    if row.number(CAUSE)? == NO_CAUSE {
        return None;
    }
    let words = row.text(CAUSE_IN_WORDS);
    let words = words.filter(|words| !words.eq_ignore_ascii_case("none"));
    words.or_else(|| row.word(CAUSE, &CISCOS_CAUSES).map(str::to_string))
}

/// The rows of the unit with the most ports, by port. A row of the Fibre Alliance's tables is
/// named by a unit and a port, and a switch may answer for more units than itself.
pub(super) fn of_main_unit(rows: &Rows) -> BTreeMap<u32, &Row> {
    let mut units: BTreeMap<&[u32], BTreeMap<u32, &Row>> = BTreeMap::new();
    for (index, row) in rows.iter() {
        if let Some((port, unit)) = index.split_last().filter(|(_, unit)| !unit.is_empty()) {
            units.entry(unit).or_default().insert(*port, row);
        }
    }
    let mut main = BTreeMap::new();
    for ports in units.into_values() {
        if ports.len() > main.len() {
            main = ports;
        }
    }
    main
}

/// The interface of each port of a Brocade switch, given with its slot and number. These are in
/// the name of the interface too; where they are not, Fabric OS numbers both alike.
pub(super) fn interfaces_of_ports(
    ports: &BTreeMap<u32, Option<String>>,
    interfaces: &[SnmpInterface],
) -> BTreeMap<u32, u32> {
    let mut free: BTreeSet<u32> = BTreeSet::new();
    let mut by_name: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    for interface in interfaces {
        free.insert(interface.interface_index);
        for name in names_of(interface).filter_map(slot_and_number) {
            by_name.entry(name).or_insert(interface.interface_index);
        }
    }
    let mut found = BTreeMap::new();
    for (port, specifier) in ports {
        let name = specifier.as_deref().and_then(slot_and_number);
        let interface = name.and_then(|name| by_name.get(&name));
        if let Some(interface) = interface.filter(|interface| free.remove(*interface)) {
            found.insert(*port, *interface);
        }
    }
    for port in ports.keys() {
        if !found.contains_key(port) {
            let interface = port.checked_add(0x3fff_ffff);
            if let Some(interface) = interface.filter(|interface| free.remove(interface)) {
                found.insert(*port, interface);
            }
        }
    }
    found
}

/// The slot and the number in "FC port 3/15" and "3/15". A switch without slots gives the number
/// alone, which is the one of slot 0.
fn slot_and_number(name: &str) -> Option<(u32, u32)> {
    let name = name.trim().to_ascii_lowercase();
    let port = name.strip_prefix("fc").map(str::trim_start);
    let port = port.and_then(|port| port.strip_prefix("port"));
    let port = port.filter(|port| port.starts_with(char::is_whitespace));
    let port = port.map_or(name.as_str(), str::trim_start);
    let (slot, number) = port.split_once('/').unwrap_or(("0", port));
    Some((slot.parse().ok()?, number.parse().ok()?))
}
