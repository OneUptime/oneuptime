//! The ports, optics and table rows of a network device a criteria on every one of them ("*") is
//! judged on, one at a time (`PerEntityCriteriaFanOut.ts`). Which of them is the criteria's own:
//! another criteria of the monitor that watches every port takes none of the places of one that
//! watches every optic.

use super::*;

/// A list of ports in the walk of a device.
struct PortList {
    /// Its key in the walk.
    key: &'static str,
    /// What a port's name is called there.
    name: [&'static str; 2],
    words: PartWords,
}

const INTERFACES: PortList = PortList {
    key: "interfaces",
    name: ["name", "interfaceName"],
    words: PartWords {
        heading: "Interface",
        value_kind: "interface",
        unit: None,
    },
};
/// The ports that have an optic, or had one.
const TRANSCEIVERS: PortList = PortList {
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

/// What the "*" of a filter stands for.
#[derive(Debug)]
enum EveryOne {
    Interface,
    Transceiver,
    /// Every row of the table with this key.
    RowOf(String),
}

impl PartialEq for EveryOne {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::RowOf(key), Self::RowOf(other)) => key.eq_ignore_ascii_case(other),
            (Self::Interface, Self::Interface) | (Self::Transceiver, Self::Transceiver) => true,
            _ => false,
        }
    }
}

fn has_wildcard(filter: &Map<String, Value>, option: &str) -> bool {
    filter
        .get("snmpMonitorOptions")
        .and_then(|options| options.get(option))
        .and_then(Value::as_str)
        .is_some_and(|named| named.trim() == "*")
}

/// What the "*" of a filter stands for; `None` for a filter without one.
fn every_one_of(filter: &Map<String, Value>) -> Option<EveryOne> {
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

/// The ports, optics and table rows the criteria is judged on; `None` for a criteria that names
/// no "every one", which judges the device as a whole.
pub(super) fn parts_of_device(
    criteria: &Map<String, Value>,
    response: &Value,
) -> Option<Vec<CheckedPart>> {
    let mut named: Vec<EveryOne> = Vec::new();
    for key in ["filters", "recoveryFilters"] {
        let filters = criteria.get(key).and_then(Value::as_array);
        for filter in filters.into_iter().flatten().filter_map(Value::as_object) {
            if let Some(every_one) = every_one_of(filter).filter(|one| !named.contains(one)) {
                named.push(every_one);
            }
        }
    }
    if named.is_empty() {
        return None;
    }

    let walk = response.get("snmpResponse");
    let mut parts = if named.contains(&EveryOne::Interface) {
        // The optics are in these ports: a criteria on both is judged port by port.
        ports(criteria, walk, &INTERFACES)
    } else if named.contains(&EveryOne::Transceiver) {
        ports(criteria, walk, &TRANSCEIVERS)
    } else {
        Vec::new()
    };
    for every_one in &named {
        if let EveryOne::RowOf(table) = every_one {
            parts.extend(rows_of_table(criteria, walk, table));
        }
    }
    Some(parts)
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
fn ports(criteria: &Map<String, Value>, walk: Option<&Value>, list: &PortList) -> Vec<CheckedPart> {
    let mut seen = HashSet::new();
    let named: Vec<(&str, Option<&str>)> = walk
        .and_then(|walk| walk.get(list.key))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|port| {
            let name = trimmed_text(port, &list.name)?;
            let alias = port.get("alias").or_else(|| port.get("interfaceAlias"));
            let alias = alias.and_then(Value::as_str);
            seen.insert(name.to_ascii_lowercase())
                .then_some((name, alias.filter(|alias| !alias.is_empty())))
        })
        .collect();
    let port = |&(name, alias): &(&str, Option<&str>)| {
        let shown = match alias.map(str::trim).filter(|alias| !alias.is_empty()) {
            Some(alias) => format!("{name} ({alias})"),
            None => name.to_string(),
        };
        let labels = [("interfaceName", Some(name)), ("interfaceAlias", alias)];
        let labels = labels
            .into_iter()
            .filter_map(|(label, value)| Some((label.to_string(), json!(value?))))
            .collect();
        CheckedPart::new(
            &list.words,
            shown.clone(),
            shown,
            labels,
            narrowed_to_port(criteria, name),
        )
    };
    first_parts(criteria, list.key, &named)
        .iter()
        .map(port)
        .collect()
}

/// The rows of a table of the walk, each by its name, or by its index when another row has the
/// name too. None of a table the walk did not read.
fn rows_of_table(
    criteria: &Map<String, Value>,
    walk: Option<&Value>,
    key: &str,
) -> Vec<CheckedPart> {
    let table: Option<&Value> = match walk.and_then(|walk| walk.get("tables")) {
        Some(Value::Array(tables)) => tables.iter().find(|table| {
            table
                .get("key")
                .and_then(Value::as_str)
                .is_some_and(|name| name.trim().eq_ignore_ascii_case(key))
        }),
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
    let scoped: Vec<(&str, &str, String)> = named
        .iter()
        .filter_map(|&(label, index)| {
            let lowered = label.to_ascii_lowercase();
            let is_only_one = rows_named.get(&lowered) == Some(&1);
            let scope = if is_only_one && !lowered.starts_with("index:") {
                label.to_string()
            } else {
                format!("index:{index}")
            };
            seen.insert(scope.to_ascii_lowercase())
                .then_some((label, index, scope))
        })
        .collect();

    let row = |(label, index, scope): &(&str, &str, String)| {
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
        let criteria = narrowed_to_row(criteria, key, scope);
        CheckedPart::new(&TABLE_ROW, shown.clone(), shown, labels, criteria)
    };
    first_parts(criteria, table_name, &scoped)
        .iter()
        .map(row)
        .collect()
}

/// The criteria with every filter on every port or optic read for one port.
fn narrowed_to_port(criteria: &Map<String, Value>, name: &str) -> Map<String, Value> {
    narrowed(criteria, "interfaceName", name, |every_one| {
        matches!(every_one, EveryOne::Interface | EveryOne::Transceiver)
    })
}

/// The criteria with every filter on every row of the table read for one row.
fn narrowed_to_row(criteria: &Map<String, Value>, table: &str, scope: &str) -> Map<String, Value> {
    narrowed(
        criteria,
        "tableRow",
        scope,
        |every_one| matches!(every_one, EveryOne::RowOf(key) if key.eq_ignore_ascii_case(table)),
    )
}

/// The criteria with `name` in the place of the "*" of each filter that stands for it.
fn narrowed(
    criteria: &Map<String, Value>,
    option: &str,
    name: &str,
    stands_for_it: impl Fn(&EveryOne) -> bool,
) -> Map<String, Value> {
    let mut narrowed = criteria.clone();
    for key in ["filters", "recoveryFilters"] {
        let filters = narrowed.get_mut(key).and_then(Value::as_array_mut);
        for filter in filters
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            if !every_one_of(filter).is_some_and(|every_one| stands_for_it(&every_one)) {
                continue;
            }
            if let Some(Value::Object(options)) = filter.get_mut("snmpMonitorOptions") {
                options.insert(option.to_string(), Value::String(name.to_string()));
            }
        }
    }
    narrowed
}
