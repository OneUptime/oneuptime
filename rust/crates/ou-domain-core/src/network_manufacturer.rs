//! Who made a device, as the Devices list, its filters and its groups read it: the
//! `manufacturer` column, worked out of what the device answers and what discovery read
//! (`getStoredNetworkDeviceManufacturer`), and written again whenever one of those changes
//! (`NetworkDeviceService.refreshManufacturer`).

use crate::network_import::vendor::vendor_name;
use crate::system_description::parse_system_description;
use chrono::{DateTime, Utc};
use ou_db_pg::{one_of_many, StoredJson};
use ou_model_hooks::js;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The longest manufacturer the column holds (`MAX_STORED_MANUFACTURER_LENGTH`).
const MAX_MANUFACTURER_LENGTH: usize = 100;
/// Devices one read takes (`MANUFACTURER_REFRESH_CHUNK_SIZE`).
const REFRESH_CHUNK_SIZE: usize = 500;
/// How often a device that changed while it was worked out is read again
/// (`MANUFACTURER_REFRESH_ATTEMPTS`).
const REFRESH_ATTEMPTS: usize = 3;

/// The columns a manufacturer is worked out of (`NETWORK_DEVICE_MANUFACTURER_INPUT_COLUMNS`).
pub const MANUFACTURER_INPUTS: [&str; 5] = [
    "vendor",
    "sysDescr",
    "sysObjectId",
    "lastSnmpSeenAt",
    "discoveredDetails",
];

/// The discovered details it is worked out of (`NETWORK_DEVICE_MANUFACTURER_DISCOVERED_KEYS`).
const MANUFACTURER_DETAILS: [&str; 4] = ["sysDescr", "sysObjectId", "vendor", "controller"];

/// What a device's manufacturer is worked out of.
#[derive(Debug, Clone, Copy, Default)]
pub struct ManufacturerInputs<'a> {
    /// The maker its polls or a person said.
    pub vendor: Option<&'a str>,
    /// What its last poll answered it is.
    pub sys_descr: Option<&'a str>,
    /// The object identifier its last poll answered.
    pub sys_object_id: Option<&'a str>,
    /// When that was.
    pub last_polled_at: Option<DateTime<Utc>>,
    /// What discovery read about it.
    pub details: Option<&'a Value>,
}

/// `text` trimmed, when something is left of it (`readText`).
pub(crate) fn given(text: Option<&str>) -> Option<&str> {
    text.map(js::trim).filter(|text| !text.is_empty())
}

/// Whether this is what an SNMP agent answers for itself. It says who wrote the agent, not who
/// made the device.
fn is_agent(vendor: &str) -> bool {
    vendor.eq_ignore_ascii_case("net-snmp")
}

/// Who made a host that a scan found, by every name a rule may know them by: the one its object
/// identifier is registered to, and the one its description says, which its page will show once
/// it is imported. An SNMP agent's name comes after both.
pub fn makers_of_scanned(sys_object_id: Option<&str>, sys_descr: Option<&str>) -> Vec<String> {
    let on_its_page = ManufacturerInputs {
        sys_descr,
        sys_object_id,
        ..ManufacturerInputs::default()
    }
    .manufacturer();
    let registered = vendor_name(sys_object_id, sys_descr).map(str::to_string);
    let mut makers: Vec<String> = registered.into_iter().chain(on_its_page).collect();
    makers.dedup();
    makers.sort_by_key(|maker| is_agent(maker));
    makers
}

impl<'a> ManufacturerInputs<'a> {
    /// What a create or an update sends of them.
    pub fn of_row(row: &'a Map<String, Value>) -> Self {
        let text = |column: &str| row.get(column).and_then(Value::as_str);
        Self {
            vendor: text("vendor"),
            sys_descr: text("sysDescr"),
            sys_object_id: text("sysObjectId"),
            last_polled_at: text("lastSnmpSeenAt")
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.with_timezone(&Utc)),
            details: row.get("discoveredDetails"),
        }
    }

    /// What discovery read as `field`, and when.
    pub(crate) fn discovered(&self, field: &str) -> Option<(&'a str, Option<DateTime<Utc>>)> {
        let entry = self.details?.get(field)?;
        let value = given(entry.get("value").and_then(Value::as_str))?;
        let read_at = entry
            .get("readAt")
            .and_then(Value::as_str)
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc));
        Some((value, read_at))
    }

    /// What the device says as `field`: its last poll's answer, or what discovery read since
    /// (`readPolledColumn`).
    pub(crate) fn answered(&self, column: Option<&'a str>, field: &str) -> Option<&'a str> {
        let discovered = self.discovered(field);
        let Some(column) = given(column) else {
            return discovered.map(|(value, _)| value);
        };
        match (discovered, self.last_polled_at) {
            (Some((value, Some(read_at))), Some(polled_at)) if read_at > polled_at => Some(value),
            _ => Some(column),
        }
    }

    /// The maker its polls or a person said, else the maker of the controller it is managed with.
    pub(crate) fn stored_vendor(&self) -> Option<&'a str> {
        let is_merakis = self
            .details
            .and_then(|details| details.get("controller")?.get("provider")?.as_str())
            == Some("meraki");
        given(self.vendor).or(is_merakis.then_some("Cisco Meraki"))
    }

    /// The manufacturer, as the column holds it (`getStoredNetworkDeviceManufacturer`).
    pub fn manufacturer(&self) -> Option<String> {
        let sys_descr = self.answered(self.sys_descr, "sysDescr");
        let sys_object_id = self.answered(self.sys_object_id, "sysObjectId");
        let from_enterprise = vendor_name(sys_object_id, sys_descr);
        let stored = self.stored_vendor();
        let maker = stored
            .filter(|stored| Some(*stored) != from_enterprise && !is_agent(stored))
            .or_else(|| parse_system_description(sys_descr?).manufacturer)
            .or_else(|| stored.or(from_enterprise).filter(|maker| !is_agent(maker)))
            .or_else(|| self.discovered("vendor").map(|(vendor, _)| vendor))?;
        Some(js::slice(maker, MAX_MANUFACTURER_LENGTH).to_string())
    }
}

/// Whether a change to the discovered details can change a manufacturer
/// (`isNetworkDeviceManufacturerDiscoveredPatch`).
pub fn changes_manufacturer<'a>(details: impl IntoIterator<Item = &'a String>) -> bool {
    details
        .into_iter()
        .any(|key| MANUFACTURER_DETAILS.contains(&key.as_str()))
}

/// The fingerprint of what a device's manufacturer is worked out of
/// (`getManufacturerInputsFingerprintSql`).
const FINGERPRINT: &str = r#"md5(jsonb_build_array(nd."vendor", nd."sysDescr", nd."sysObjectId", extract(epoch from nd."lastSnmpSeenAt"), nd."discoveredDetails")::text)"#;

/// Works the devices' manufacturers out again and writes those that changed. One whose answers
/// changed meanwhile is read again: what is written is always of what is stored. One whose details
/// cannot be read keeps the maker it has. Returns how many were written.
pub async fn refresh_manufacturer(pool: &PgPool, device_ids: &[Uuid]) -> Result<u64, sqlx::Error> {
    let mut written = 0u64;
    for chunk in device_ids.chunks(REFRESH_CHUNK_SIZE) {
        let mut pending = chunk.to_vec();
        for _ in 0..REFRESH_ATTEMPTS {
            if pending.is_empty() {
                break;
            }
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT nd."_id", nd."vendor", nd."sysDescr", nd."sysObjectId",
                          nd."lastSnmpSeenAt", nd."discoveredDetails", nd."manufacturer",
                          {FINGERPRINT} AS "inputsFingerprint"
                   FROM "NetworkDevice" AS nd
                   WHERE nd."_id" = ANY($1) AND nd."deletedAt" IS NULL"#
            )))
            .bind(&pending)
            .fetch_all(pool)
            .await?;
            pending.clear();
            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let vendor: Option<String> = row.try_get("vendor")?;
                let sys_descr: Option<String> = row.try_get("sysDescr")?;
                let sys_object_id: Option<String> = row.try_get("sysObjectId")?;
                let details = row.try_get::<Option<StoredJson>, _>("discoveredDetails");
                let Some(details) = one_of_many("network device", Some(id), details) else {
                    continue;
                };
                let manufacturer = ManufacturerInputs {
                    vendor: vendor.as_deref(),
                    sys_descr: sys_descr.as_deref(),
                    sys_object_id: sys_object_id.as_deref(),
                    last_polled_at: row.try_get("lastSnmpSeenAt")?,
                    details: details.as_ref().map(|StoredJson(details)| details),
                }
                .manufacturer();
                let stored: Option<String> = row.try_get("manufacturer")?;
                if manufacturer == stored.filter(|stored| !stored.is_empty()) {
                    continue;
                }
                let fingerprint: String = row.try_get("inputsFingerprint")?;
                let wrote = sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "NetworkDevice" AS nd SET "manufacturer" = $2
                       WHERE nd."_id" = $1 AND nd."deletedAt" IS NULL AND {FINGERPRINT} = $3"#
                )))
                .bind(id)
                .bind(&manufacturer)
                .bind(&fingerprint)
                .execute(pool)
                .await?
                .rows_affected();
                if wrote > 0 {
                    written += 1;
                } else {
                    pending.push(id);
                }
            }
        }
        if !pending.is_empty() {
            tracing::warn!(
                "The maker of {} network device(s) was not written: each changed again every time it was read. Their next write works it out again.",
                pending.len()
            );
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_description_names_its_maker() {
        for (description, maker) in [
            (
                "Cisco IOS Software [Amsterdam], Catalyst L3 Switch Software",
                Some("Cisco"),
            ),
            (
                "Meraki MS220-8P Cloud Managed PoE Switch",
                Some("Cisco Meraki"),
            ),
            (
                "Cisco NX-OS(tm) m9100, Software (m9100-s5ek9-mz)",
                Some("Cisco"),
            ),
            (
                "Aruba JL253A 2930F-24G-4SFP+ Switch, revision WC.16.10.0003, ROM WC.16.01.0006",
                Some("Aruba"),
            ),
            (
                "HP J9773A 2530-24G-PoEP Switch, revision YA.16.05, ROM YA.15.20",
                Some("HPE"),
            ),
            (
                "S5735-L24T4S-A1\r\nHuawei Versatile Routing Platform Software",
                Some("Huawei"),
            ),
            ("U6-Lite 6.5.28.14491", Some("Ubiquiti")),
            ("Linux store-nas 5.10.0-21-amd64", None),
        ] {
            assert_eq!(
                parse_system_description(description).manufacturer,
                maker,
                "{description}"
            );
        }
    }

    #[test]
    fn the_best_word_on_who_made_a_device_is_kept() {
        let maker = |inputs: ManufacturerInputs<'_>| inputs.manufacturer();
        let linux = ManufacturerInputs {
            vendor: Some("Net-SNMP"),
            sys_descr: Some("Linux store-nas 5.10.0"),
            sys_object_id: Some("1.3.6.1.4.1.8072.3.2.10"),
            ..ManufacturerInputs::default()
        };
        // The agent's maker is nobody's word on the device.
        assert_eq!(maker(linux), None);
        let listed = json!({ "vendor": { "value": "Synology", "readAt": "2026-12-01T00:00:00Z" } });
        assert_eq!(
            maker(ManufacturerInputs {
                details: Some(&listed),
                ..linux
            })
            .as_deref(),
            Some("Synology")
        );
        // What a person said stands.
        assert_eq!(
            maker(ManufacturerInputs {
                vendor: Some("SICOM"),
                details: Some(&listed),
                ..linux
            })
            .as_deref(),
            Some("SICOM")
        );
        let meraki = json!({ "controller": { "provider": "meraki" } });
        assert_eq!(
            maker(ManufacturerInputs {
                details: Some(&meraki),
                ..ManufacturerInputs::default()
            })
            .as_deref(),
            Some("Cisco Meraki")
        );
        // Discovery read another machine's answer after the last poll.
        let newer = json!({ "sysObjectId": { "value": "1.3.6.1.4.1.14988.1", "readAt": "2026-12-02T00:00:00Z" } });
        let polled = ManufacturerInputs {
            sys_object_id: Some("1.3.6.1.4.1.9.1.1"),
            last_polled_at: DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
                .ok()
                .map(|at| at.with_timezone(&Utc)),
            details: Some(&newer),
            ..ManufacturerInputs::default()
        };
        assert_eq!(maker(polled).as_deref(), Some("MikroTik"));
    }
}
