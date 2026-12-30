//! The ports, optics and table rows of a network device that a criteria names all at once with
//! "*" (`PerEntityCriteriaFanOut.ts`).

use super::parts::{CheckedPart, EveryOne, PartName, PartWords};
use super::*;

/// A list of ports in the walk of a device.
pub(super) struct PortList {
    /// Its key in the walk.
    key: &'static str,
    /// What a port's name is called there.
    name: [&'static str; 2],
    words: PartWords,
}

pub(super) const INTERFACES: PortList = PortList {
    key: "interfaces",
    name: ["name", "interfaceName"],
    words: PartWords {
        heading: "Interface",
        value_kind: "interface",
        unit: None,
    },
};
/// The ports that have an optic, or had one.
pub(super) const TRANSCEIVERS: PortList = PortList {
    key: "transceivers",
    name: ["interfaceName", "name"],
    words: PartWords {
        heading: "Transceiver",
        value_kind: "transceiver",
        unit: None,
    },
};
const TABLE_ROW: PartWords = PartWords {
    heading: "Table Row",
    value_kind: "snmp_table_row",
    unit: None,
};

fn has_wildcard(filter: &Map<String, Value>, option: &str) -> bool {
    filter
        .get("snmpMonitorOptions")
        .and_then(|options| options.get(option))
        .and_then(Value::as_str)
        .is_some_and(|named| named.trim() == "*")
}

/// What the "*" of a filter stands for; `None` for a filter without one.
pub(super) fn every_one_of_device(filter: &Map<String, Value>) -> Option<EveryOne> {
    match text_of(filter, "checkOn") {
        extra_check_on::SNMP_INTERFACE_IS_DOWN
        | extra_check_on::SNMP_INTERFACE_UTILIZATION
        | extra_check_on::SNMP_INTERFACE_ERRORS
        | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER
            if has_wildcard(filter, "interfaceName") =>
        {
            Some(EveryOne::Interface)
        }
        extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
        | extra_check_on::SNMP_TRANSCEIVER_ALARM
        | extra_check_on::SNMP_TRANSCEIVER_WARNING
        | extra_check_on::SNMP_TRANSCEIVER_READING
        | extra_check_on::SNMP_TRANSCEIVER_RX_DROP
            if has_wildcard(filter, "interfaceName") =>
        {
            Some(EveryOne::Transceiver)
        }
        extra_check_on::SNMP_TABLE_VALUE | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY
            if has_wildcard(filter, "tableRow") =>
        {
            let key = filter
                .get("snmpMonitorOptions")
                .and_then(|options| options.get("tableKey"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|key| !key.is_empty())?;
            Some(EveryOne::RowOf(key.to_string()))
        }
        _ => None,
    }
}

fn trimmed_text<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| value.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The ports of a list of the walk, each once by its name. What somebody called a port on the
/// device, its alias, is a label of its series too: its records show it, and an incident that is
/// open from before the upgrade to this server stays the incident of the port.
pub(super) fn ports(walk: Option<&Value>, list: &PortList) -> Vec<CheckedPart> {
    let mut seen = HashSet::new();
    let listed = walk.and_then(|walk| walk.get(list.key));
    let listed = listed.and_then(Value::as_array).into_iter().flatten();
    let port = |port| {
        let name = trimmed_text(port, &list.name)?;
        if !seen.insert(name.to_ascii_lowercase()) {
            return None;
        }
        let alias = port.get("alias").or_else(|| port.get("interfaceAlias"));
        let alias = alias.and_then(Value::as_str);
        let alias = alias.filter(|alias| !alias.is_empty());
        let shown = match alias.map(str::trim).filter(|alias| !alias.is_empty()) {
            Some(alias) => format!("{name} ({alias})"),
            None => name.to_string(),
        };
        let labels = [("interfaceName", Some(name)), ("interfaceAlias", alias)];
        let labels = labels
            .into_iter()
            .filter_map(|(label, value)| Some((label.to_string(), json!(value?))))
            .collect();
        let name = PartName::Port(name.to_string());
        Some(CheckedPart::new(
            &list.words,
            name,
            shown.clone(),
            shown,
            labels,
        ))
    };
    listed.filter_map(port).collect()
}

/// The rows of a table of the walk, each by its name, or by its index when another row has the
/// name too. None of a table the walk did not read.
pub(super) fn rows_of_table(walk: Option<&Value>, key: &str) -> Vec<CheckedPart> {
    let table: Option<&Value> = match walk.and_then(|walk| walk.get("tables")) {
        Some(Value::Array(_)) => walked_table(walk, key),
        Some(Value::Object(tables)) => tables
            .iter()
            .find(|(name, _)| name.trim().eq_ignore_ascii_case(key))
            .map(|(_, table)| table),
        _ => None,
    };
    let Some(table) = table.filter(|table| trimmed_text(table, &["failureCause"]).is_none()) else {
        return Vec::new();
    };
    let table_name = trimmed_text(table, &["name"]).unwrap_or(key);

    let named: Vec<(&str, &str)> = table
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let label = trimmed_text(row, &["label", "name", "key", "index"])?;
            Some((label, trimmed_text(row, &["index"]).unwrap_or(label)))
        })
        .collect();
    // How a filter names each row (`SnmpTableListUtil.getRowScope`).
    let mut rows_named: HashMap<String, usize> = HashMap::new();
    for (label, index) in &named {
        let (label, index) = (label.to_ascii_lowercase(), index.to_ascii_lowercase());
        if label != index {
            *rows_named.entry(index).or_default() += 1;
        }
        *rows_named.entry(label).or_default() += 1;
    }
    let mut seen = HashSet::new();
    let row = |(label, index): (&str, &str)| {
        let lowered = label.to_ascii_lowercase();
        let is_only_one = rows_named.get(&lowered) == Some(&1);
        let row = if is_only_one && !lowered.starts_with("index:") {
            label.to_string()
        } else {
            format!("index:{index}")
        };
        if !seen.insert(row.to_ascii_lowercase()) {
            return None;
        }
        let mut labels = Map::from_iter([
            (
                "snmpTable".to_string(),
                Value::String(table_name.to_string()),
            ),
            ("snmpTableRow".to_string(), Value::String(label.to_string())),
        ]);
        let mut shown = format!("{table_name}: {label}");
        if label != index {
            labels.insert(
                "snmpTableRowIndex".to_string(),
                Value::String(index.to_string()),
            );
            shown.push_str(&format!(" ({index})"));
        }
        let name = PartName::Row {
            table: key.to_string(),
            row,
        };
        Some(CheckedPart::new(
            &TABLE_ROW,
            name,
            shown.clone(),
            shown,
            labels,
        ))
    };
    named.iter().copied().filter_map(row).collect()
}
