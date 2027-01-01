//! What a poll of a network device could not read. A filter on it is not met, and nobody knows
//! whether it should be: what its criteria opened stays open until a poll says more.

use super::snmp_table_rows::table_with_key;
use super::{extra_check_on, interface_matches_scope, text_of};
use crate::criteria::text_at;
use crate::criteria::words::quoted::why_it_failed;
use serde_json::{Map, Value};

/// How a Node probe says that nobody asks a device for anything over SNMP. It calls the device
/// offline then.
const NOTHING_TO_READ: &str = "No OIDs configured";

/// Why the probe could not read the ports of a device to the end of the list.
pub(crate) fn why_ports_were_not_read(walk: &Value) -> Option<&str> {
    text_at(walk, "interfaceWalkFailure")
}

/// The port of a device that a criteria asks for by its name and that its poll did not list
/// (`network_device_ports`). A criteria on every port asks for none by its name.
pub(super) fn unlisted_port<'a>(walk: &'a Value, name: &str) -> Option<&'a Value> {
    if matches!(name.trim(), "" | "*") {
        return None;
    }
    let unlisted = walk.get("unlistedInterfaces")?.as_array()?;
    unlisted
        .iter()
        .find(|port| interface_matches_scope(port, Some(name)))
}

/// Why a poll did not read what `filter` asks for. `None` when it did, and for a filter on what
/// is not read from the device's answers.
pub(super) fn why_poll_did_not_read(check: &Value, filter: &Map<String, Value>) -> Option<String> {
    let walk = check.get("snmpResponse").filter(|walk| walk.is_object())?;
    let check_on = text_of(filter, "checkOn");
    let options = filter.get("snmpMonitorOptions");
    let option = |name: &str| options.and_then(|options| text_at(options, name));
    let why = match check_on {
        extra_check_on::SNMP_OID_EXISTS
        | extra_check_on::SNMP_OID_VALUE
        | extra_check_on::SNMP_OID_RATE
        | extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
        | extra_check_on::SNMP_TRANSCEIVER_ALARM
        | extra_check_on::SNMP_TRANSCEIVER_WARNING
        | extra_check_on::SNMP_TRANSCEIVER_READING
        | extra_check_on::SNMP_TRANSCEIVER_RX_DROP => None,
        extra_check_on::SNMP_INTERFACE_IS_DOWN
        | extra_check_on::SNMP_INTERFACE_UTILIZATION
        | extra_check_on::SNMP_INTERFACE_ERRORS
        | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER => {
            why_port_was_not_read(walk, option("interfaceName"))
        }
        extra_check_on::SNMP_TABLE_VALUE
        | extra_check_on::SNMP_TABLE_ROW_COUNT
        | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
            let table = option("tableKey").and_then(|key| table_with_key(walk, key));
            table.and_then(|table| {
                let (name, cause) = (text_at(table, "name"), text_at(table, "failureCause")?);
                let (name, cause) = (name.unwrap_or_default(), why_it_failed(cause));
                Some(format!(
                    "The SNMP table {name} could not be read on this check: {cause}"
                ))
            })
        }
        _ => return None,
    };
    let is_offline = walk.get("isOnline") == Some(&Value::Bool(false));
    let cause = text_at(walk, "failureCause").unwrap_or_default();
    let why = if is_offline && !cause.starts_with(NOTHING_TO_READ) {
        "The device did not answer SNMP on this check.".to_string()
    } else {
        why?
    };
    let end = if why.ends_with('.') { "" } else { "." };
    Some(format!("{why}{end} {check_on} was not judged."))
}

/// Why a walk says nothing of the port with this name, or of any port when no name is given.
fn why_port_was_not_read(walk: &Value, name: Option<&str>) -> Option<String> {
    let listed = walk.get("interfaces").and_then(Value::as_array);
    let mut listed = listed.into_iter().flatten();
    if listed.any(|port| interface_matches_scope(port, name)) {
        return None;
    }
    if let Some(cause) = why_ports_were_not_read(walk) {
        let cause = why_it_failed(cause);
        return Some(format!(
            "The ports of the device could not be read on this check: {cause}"
        ));
    }
    let name = name?;
    let missing = unlisted_port(walk, name)?;
    (missing.get("isGone") == Some(&Value::Bool(false))).then(|| {
        format!(
            "The device did not list {name} on this check. It counts as gone when the next check \
             does not list it either."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::error::Error;

    /// Issue #17813: which checks say nothing of what a filter asks for.
    #[test]
    fn what_a_poll_did_not_read_is_said_for_the_filters_on_it() -> Result<(), Box<dyn Error>> {
        const NO_ANSWER: &str = "The device did not answer SNMP on this check.";
        const NO_PORTS: &str =
            "The ports of the device could not be read on this check: Request timed out.";
        const NO_TABLE: &str =
            "The SNMP table VPN Tunnels could not be read on this check: Request timed out.";
        const NOT_LISTED: &str = "The device did not list Gi1/0/2 on this check. It counts as \
                                  gone when the next check does not list it either.";
        let first = json!({ "interfaceIndex": 1, "name": "Gi1/0/1", "isOperationallyUp": true });
        let port = |name: &str| json!({ "interfaceName": name });
        let every_port = [
            extra_check_on::SNMP_INTERFACE_IS_DOWN,
            extra_check_on::SNMP_INTERFACE_UTILIZATION,
            extra_check_on::SNMP_INTERFACE_ERRORS,
            extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER,
        ];
        let every_table = [
            extra_check_on::SNMP_TABLE_VALUE,
            extra_check_on::SNMP_TABLE_ROW_COUNT,
            extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
        ];
        let every_oid = [
            extra_check_on::SNMP_OID_EXISTS,
            extra_check_on::SNMP_OID_VALUE,
            extra_check_on::SNMP_OID_RATE,
        ];
        let every_optic = [
            extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED,
            extra_check_on::SNMP_TRANSCEIVER_ALARM,
            extra_check_on::SNMP_TRANSCEIVER_WARNING,
            extra_check_on::SNMP_TRANSCEIVER_READING,
            extra_check_on::SNMP_TRANSCEIVER_RX_DROP,
        ];
        let failed = "Request timed out";
        let tables = |cause: Value| {
            json!({ "isOnline": true,
                    "tables": [{ "key": "vpn", "name": "VPN Tunnels", "rows": [],
                                 "failureCause": cause }] })
        };
        let unlisted = |is_gone: bool| {
            json!({ "isOnline": true, "interfaces": [first],
                    "unlistedInterfaces": [{ "name": "Gi1/0/2", "isGone": is_gone }] })
        };
        let cut_short = json!({ "isOnline": true, "interfaces": [first],
                                "interfaceWalkFailure": failed });
        let no_ports = json!({ "isOnline": true, "interfaceWalkFailure": failed });
        let offline = json!({ "isOnline": false, "failureCause": failed });
        let nothing_to_read =
            json!({ "isOnline": false, "failureCause": "No OIDs configured for SNMP monitor" });
        let vpn = json!({ "tableKey": "vpn" });
        let oid = json!({ "oid": "1.2" });
        for (walk, checks, options, why) in [
            (&offline, &every_port[..], port("*"), Some(NO_ANSWER)),
            (&offline, &every_table[..], vpn.clone(), Some(NO_ANSWER)),
            (&offline, &every_oid[..], oid.clone(), Some(NO_ANSWER)),
            (&offline, &every_optic[..], port("*"), Some(NO_ANSWER)),
            (&nothing_to_read, &every_port[..], port("*"), None),
            (&nothing_to_read, &every_port[..], port("Gi1/0/2"), None),
            (&nothing_to_read, &every_table[..], vpn.clone(), None),
            (&nothing_to_read, &every_oid[..], oid.clone(), None),
            (&nothing_to_read, &every_optic[..], port("*"), None),
            (&no_ports, &every_port[..], port("*"), Some(NO_PORTS)),
            (&no_ports, &every_port[..], port(""), Some(NO_PORTS)),
            (&no_ports, &every_port[..], port("Gi1/0/2"), Some(NO_PORTS)),
            (&no_ports, &every_oid[..], oid, None),
            (&no_ports, &every_optic[..], port("*"), None),
            // Of a list that was cut short, the ports in it were read.
            (&cut_short, &every_port[..], port("*"), None),
            (&cut_short, &every_port[..], port("Gi1/0/1"), None),
            (&cut_short, &every_port[..], port("Gi1/0/2"), Some(NO_PORTS)),
            (
                &unlisted(false),
                &every_port[..],
                port("Gi1/0/2"),
                Some(NOT_LISTED),
            ),
            (&unlisted(true), &every_port[..], port("Gi1/0/2"), None),
            (&unlisted(false), &every_port[..], port("Gi1/0/9"), None),
            (&unlisted(false), &every_port[..], port("*"), None),
            (
                &tables(json!(failed)),
                &every_table[..],
                vpn.clone(),
                Some(NO_TABLE),
            ),
            (
                &tables(json!(failed)),
                &every_table[..],
                json!({ "tableKey": "fans" }),
                None,
            ),
            (&tables(Value::Null), &every_table[..], vpn.clone(), None),
        ] {
            for check_on in checks {
                let filter = json!({ "checkOn": check_on, "snmpMonitorOptions": options });
                let filter = filter.as_object().ok_or("a filter")?;
                let said = why_poll_did_not_read(&json!({ "snmpResponse": walk }), filter);
                let expected = why.map(|why| format!("{why} {check_on} was not judged."));
                assert_eq!(said, expected, "{walk} {options}");
            }
        }

        // Whether the device answers is what these are about, and a trap or a ping reads nothing.
        for check_on in [
            extra_check_on::SNMP_IS_ONLINE,
            extra_check_on::ICMP_PACKET_LOSS,
        ] {
            let filter = json!({ "checkOn": check_on, "filterType": "False" });
            let filter = filter.as_object().ok_or("a filter")?;
            assert_eq!(
                why_poll_did_not_read(&json!({ "snmpResponse": offline }), filter),
                None
            );
        }
        let on_a_port = json!({ "checkOn": extra_check_on::SNMP_INTERFACE_IS_DOWN });
        let on_a_port = on_a_port.as_object().ok_or("a filter")?;
        for check in [json!({}), json!({ "snmpResponse": null })] {
            assert_eq!(why_poll_did_not_read(&check, on_a_port), None, "{check}");
        }
        Ok(())
    }
}
