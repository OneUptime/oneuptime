//! The OIDs a network device is asked for: those of its OID Collection Template and its own
//! (`SnmpOidListUtil`). Nothing is copied from one to the other: they are put together for every
//! poll, so an edited template counts from a device's next poll on.

use ou_domain_core::hooks::snmp_oid_validation::{is_valid_oid, normalize_oid};
use serde_json::{json, Value};
use std::collections::HashMap;

/// The most OIDs one device is asked for: 150 of its template and 50 of its own
/// (`MAX_EFFECTIVE_OIDS_PER_DEVICE`).
const MAX_OIDS_PER_DEVICE: usize = 200;

/// The description of a device, which every SNMP agent answers with.
const SYS_DESCR_OID: &str = "1.3.6.1.2.1.1.1.0";

/// The OIDs a probe asks a device for.
#[derive(Debug, Clone, PartialEq)]
pub struct OidsToPoll {
    /// Each as `{ oid, name? }`.
    pub oids: Vec<Value>,
    /// How many the limit left out.
    pub left_out: usize,
}

/// The OIDs a probe asks a device for: its template's and then its own. An OID in both is asked
/// for once, under the name the device gives it. A device whose interfaces are not read and that
/// names no OID is asked for its description: a probe of release 18 that is handed nothing to ask
/// reports the device as failing.
pub fn oids_to_poll(template: &[Value], own: &[Value], reads_interfaces: bool) -> OidsToPoll {
    let mut oids: Vec<Value> = Vec::new();
    let mut place_of: HashMap<String, usize> = HashMap::new();
    for entry in template.iter().chain(own) {
        let oid = normalize_oid(entry.get("oid").and_then(Value::as_str).unwrap_or_default());
        if !is_valid_oid(&oid) {
            continue;
        }
        let asked = match entry.get("name").and_then(Value::as_str) {
            Some(name) => json!({ "oid": oid, "name": name }),
            None => json!({ "oid": oid }),
        };
        match place_of.get(&oid) {
            Some(place) => oids[*place] = asked,
            None => {
                place_of.insert(oid, oids.len());
                oids.push(asked);
            }
        }
    }
    let left_out = oids.len().saturating_sub(MAX_OIDS_PER_DEVICE);
    oids.truncate(MAX_OIDS_PER_DEVICE);
    if oids.is_empty() && !reads_interfaces {
        oids.push(json!({ "oid": SYS_DESCR_OID, "name": "sysDescr" }));
    }
    OidsToPoll { oids, left_out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oid_of_the_template_and_the_device_is_asked_for_once_with_the_devices_name() {
        let template = [
            json!({ "oid": ".1.3.6.1.4.1.9.2.1.58.0", "name": "CPU", "description": "Busy time" }),
            json!({ "oid": "1.3.6.1.2.1.1.3.0" }),
        ];
        let own = [
            json!({ "oid": "1.3.6.1.4.1.9.2.1.58.0", "name": "CPU of the core switch" }),
            json!({ "oid": "sysName.0", "name": "Not a number" }),
            json!({ "oid": " 1.3.6.1.2.1.1.5.0 ", "name": "Name" }),
        ];
        assert_eq!(
            oids_to_poll(&template, &own, false),
            OidsToPoll {
                oids: vec![
                    json!({ "oid": "1.3.6.1.4.1.9.2.1.58.0", "name": "CPU of the core switch" }),
                    json!({ "oid": "1.3.6.1.2.1.1.3.0" }),
                    json!({ "oid": "1.3.6.1.2.1.1.5.0", "name": "Name" }),
                ],
                left_out: 0,
            }
        );
    }

    #[test]
    fn a_device_with_nothing_to_ask_is_asked_for_its_description() {
        let description = vec![json!({ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" })];
        assert_eq!(oids_to_poll(&[], &[], false).oids, description);
        let unreadable = [json!({ "oid": "sysDescr" }), json!({ "name": "No OID" })];
        assert_eq!(oids_to_poll(&unreadable, &[], false).oids, description);
        // The interfaces are something to ask for.
        assert!(oids_to_poll(&[], &[], true).oids.is_empty());
    }

    #[test]
    fn a_list_over_the_limit_keeps_the_templates_oids() {
        let of = |arc: u32, count: u32| -> Vec<Value> {
            (0..count)
                .map(|n| json!({ "oid": format!("1.3.6.1.4.1.{arc}.{n}") }))
                .collect()
        };
        let polled = oids_to_poll(&of(1, 190), &of(2, 20), true);
        assert_eq!(polled.oids.len(), 200);
        assert_eq!(polled.left_out, 10);
        assert_eq!(polled.oids[189]["oid"], "1.3.6.1.4.1.1.189");
        assert_eq!(polled.oids[199]["oid"], "1.3.6.1.4.1.2.9");
    }
}
