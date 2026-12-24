//! What is collected of a network device beside its template, in the form in which it is kept. An
//! OID or a table that is none is refused with what is wrong with it: nothing would be collected,
//! and nobody would be told.

use super::*;
use crate::hooks::snmp_oid_validation::{
    validate_oid_list, validate_table_list, MAX_OIDS_PER_DEVICE, MAX_OWN_OIDS_BESIDE_TEMPLATE,
    MAX_OWN_TABLES_PER_DEVICE,
};

/// Reads the tables that a write gives a device for its own.
pub(super) fn read_own_tables(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(tables) = data.get("snmpTables") {
        let label = "Device-Specific SNMP Tables";
        let read = validate_table_list(tables, MAX_OWN_TABLES_PER_DEVICE, label)?;
        data.insert("snmpTables".to_string(), read);
    }
    Ok(())
}

/// Reads the OIDs that a write gives `devices`, or a new device when there are none, for their
/// own. One that is linked to a template has room for fewer of them: its template's and its own
/// are polled together, and the last ones would be left out.
pub(super) fn read_own_oids(data: &mut PgRow, devices: &[PgRow]) -> Result<(), DbError> {
    let is_linked = |row: &PgRow| json_uuid_field(row, "oidTemplateId").is_some();
    let becomes_linked = data.contains_key("oidTemplateId").then(|| is_linked(data));
    if let Some(oids) = data.get("snmpOids") {
        let max = if becomes_linked.unwrap_or_else(|| devices.iter().any(is_linked)) {
            MAX_OWN_OIDS_BESIDE_TEMPLATE
        } else {
            MAX_OIDS_PER_DEVICE
        };
        let read = validate_oid_list(oids, max, "Device-Specific Health OIDs")?;
        data.insert("snmpOids".to_string(), read);
    } else if becomes_linked == Some(true) {
        let own = |device: &PgRow| Some(device.get("snmpOids")?.as_array()?.len());
        let most = devices.iter().filter_map(own).max().unwrap_or_default();
        if most > MAX_OWN_OIDS_BESIDE_TEMPLATE {
            return Err(DbError::BadData(format!(
                "This device has {most} device-specific Health OIDs, and a device linked to an OID Collection Template may keep at most {MAX_OWN_OIDS_BESIDE_TEMPLATE} of its own. Remove {} of them - or move them onto the template - before linking it.",
                most - MAX_OWN_OIDS_BESIDE_TEMPLATE
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is kept of `written`, or why it is refused.
    fn read(written: Value, devices: &[Value]) -> Result<Value, String> {
        let row = |value: &Value| value.as_object().cloned().unwrap_or_default();
        let devices: Vec<PgRow> = devices.iter().map(row).collect();
        let mut data = row(&written);
        read_own_tables(&mut data)
            .and_then(|()| read_own_oids(&mut data, &devices))
            .map(|()| Value::Object(data))
            .map_err(|refused| refused.to_string())
    }

    fn refusal(written: Value, devices: &[Value]) -> String {
        read(written, devices).err().unwrap_or_default()
    }

    #[test]
    fn a_devices_own_oids_fit_beside_those_of_its_template() {
        let oids = |count: usize| -> Vec<Value> {
            let oid = |last| json!({ "oid": format!("1.3.6.1.4.1.8072.{last}") });
            (1..=count).map(oid).collect()
        };
        let template = Uuid::new_v4();
        let (alone, linked) = (
            json!({ "oidTemplateId": null }),
            json!({ "oidTemplateId": template }),
        );
        let written = |count| json!({ "snmpOids": oids(count) });
        let limit = |count, max| {
            format!("Device-Specific Health OIDs: {count} OIDs is more than the limit of {max}. Remove some, or move them to another template.")
        };
        // A new device, and one that has no template.
        for devices in [std::slice::from_ref(&alone), &[]] {
            assert_eq!(read(written(200), devices), Ok(written(200)));
            assert_eq!(refusal(written(201), devices), limit(201, 200));
        }
        // One of the devices that an update writes has a template.
        let devices = [alone.clone(), linked.clone()];
        assert_eq!(read(written(50), &devices), Ok(written(50)));
        assert_eq!(refusal(written(51), &devices), limit(51, 50));
        // The write itself links it, or takes the template away.
        let links = json!({ "oidTemplateId": template, "snmpOids": oids(51) });
        assert_eq!(refusal(links.clone(), &[]), limit(51, 50));
        assert_eq!(refusal(links, &[alone]), limit(51, 50));
        let parts = json!({ "oidTemplateId": null, "snmpOids": oids(51) });
        let was_linked = std::slice::from_ref(&linked);
        assert_eq!(read(parts.clone(), was_linked), Ok(parts));
        // A template beside what the device has.
        assert_eq!(read(linked.clone(), &[written(50)]), Ok(linked.clone()));
        assert_eq!(
            refusal(linked, &[written(50), written(53)]),
            "This device has 53 device-specific Health OIDs, and a device linked to an OID Collection Template may keep at most 50 of its own. Remove 3 of them - or move them onto the template - before linking it."
        );
    }

    #[test]
    fn a_devices_own_tables_are_checked_as_a_templates_are() {
        let table = |name: &str| json!({ "name": name, "columns": [{ "oid": " .1.3.6.1.2.1.2.2.1.8 ", "name": "Up" }] });
        let kept = read(json!({ "snmpTables": [table("Tunnels"), {}] }), &[]).unwrap_or_default();
        assert_eq!(kept["snmpTables"].as_array().map(Vec::len), Some(1));
        assert_eq!(kept["snmpTables"][0]["key"], "tunnels");
        assert_eq!(
            kept["snmpTables"][0]["columns"][0]["oid"],
            "1.3.6.1.2.1.2.2.1.8"
        );
        assert_eq!(
            refusal(json!({ "snmpTables": [{ "name": "Tunnels" }] }), &[]),
            "Device-Specific SNMP Tables: the table \"Tunnels\" needs at least one column to collect."
        );
        let same_key = json!({ "snmpTables": [table("Tunnels"), table("tunnels")] });
        assert!(refusal(same_key, &[]).contains("two tables use the key \"tunnels\""));
        let eleven: Vec<Value> = (1..=11).map(|it| table(&format!("Table {it}"))).collect();
        assert_eq!(
            refusal(json!({ "snmpTables": eleven }), &[]),
            "Device-Specific SNMP Tables: 11 tables is more than the limit of 10. Remove some, or move them to another template."
        );
    }
}
