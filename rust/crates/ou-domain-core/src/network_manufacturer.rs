//! Who made a device, as the Devices list, its filters and its groups read it: the
//! `manufacturer` column, worked out of what the device answers and what discovery read
//! (`getStoredNetworkDeviceManufacturer`), and written again whenever one of those changes
//! (`NetworkDeviceService.refreshManufacturer`).

use crate::network_import::vendor::vendor_name;
use chrono::{DateTime, Utc};
use ou_model_hooks::js;
use regex_automata::meta::Regex;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::sync::OnceLock;
use uuid::Uuid;

/// The longest manufacturer the column holds (`MAX_STORED_MANUFACTURER_LENGTH`).
const MAX_MANUFACTURER_LENGTH: usize = 100;
/// How much of a system description is read (`MAX_SYSTEM_DESCRIPTION_LENGTH`).
const MAX_SYSTEM_DESCRIPTION_LENGTH: usize = 1024;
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

/// The makers a system description names, by the shape of it
/// (`SystemDescriptionUtil.RULES`, those that name one), in the order they are tried.
const DESCRIBED_MAKERS: &[(&str, &str)] = &[
    (
        r"^=?(?:Cisco\s{1,4})?Meraki\s{1,4}[A-Za-z]{1,4}\d",
        "Cisco Meraki",
    ),
    (
        r"^=?Cisco Wireless\s{1,4}CW\d{4}[A-Za-z0-9+-]{0,24}\s{1,4}Cloud Managed\b",
        "Cisco Meraki",
    ),
    (
        r"Cisco Firepower Threat Defense,?\s{1,4}Version\s{1,4}[^\s,]",
        "Cisco",
    ),
    (
        r"Cisco Adaptive Security Appliance Version\s{1,4}[^\s,]",
        "Cisco",
    ),
    (r"\bNX-OS\b", "Cisco"),
    (r"\bIOS XR\b", "Cisco"),
    (
        r"\bIOS[- ]XE\b|^Cisco IOS Software \[[A-Za-z]{2,20}\]",
        "Cisco",
    ),
    (
        r"\bCisco IOS Software\b|\bCisco Internetwork Operating System\b|\bIOS \(tm\)",
        "Cisco",
    ),
    (
        r"^Juniper Networks,?\s{1,4}Inc\.\s{1,4}[A-Za-z0-9]",
        "Juniper",
    ),
    (r"Arista Networks EOS version\s{1,4}[^\s,]", "Arista"),
    (r"^RouterOS\s{1,4}[A-Za-z0-9]", "MikroTik"),
    (
        r"^Aruba\s{1,4}[^,]{1,80}?,\s{0,4}revision\s{1,4}[^\s,]",
        "Aruba",
    ),
    (
        r"^(?:HPE?|Hewlett[- ]Packard(?: Enterprise)?|ProCurve)\s{1,4}[^,]{1,80}?,\s{0,4}revision\s{1,4}[^\s,]",
        "HPE",
    ),
    (r"(?i)Huawei Versatile Routing Platform", "Huawei"),
    (
        r"^Palo Alto Networks\s{1,4}[A-Za-z0-9]",
        "Palo Alto Networks",
    ),
    (r"^BIG-IP\s{1,4}[\w-]{1,40}\s{0,4}:", "F5"),
    (
        r"(?i)ExtremeXOS(?:\s{0,4}\([^)]{1,40}\))?\s{1,4}version\s{1,4}[^\s,]",
        "Extreme Networks",
    ),
    (r"(?i)\bDell\b[^\n]{0,60}\bOS10\b", "Dell"),
    (
        r"^(?:EdgeSwitch|USW|US)\b[^,]{0,60},\s{0,4}\d[\d.]{1,30},\s{0,4}Linux\b",
        "Ubiquiti",
    ),
    (
        r"^(?:UAP|U6|U7|UK|UAL|UBB|UDM|UXG|UCG|UDR|E7)[\w+-]{0,30}\s{1,4}\d{1,3}\.\d{1,3}\.\d{1,5}(?:\.\d{1,8})?$",
        "Ubiquiti",
    ),
    (r"^EdgeOS\s{1,4}v?\d", "Ubiquiti"),
];

/// The maker a system description names (`parseSystemDescription`).
fn described_maker(sys_descr: &str) -> Option<&'static str> {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        DESCRIBED_MAKERS
            .iter()
            .filter_map(|(pattern, maker)| Some((Regex::new(pattern).ok()?, *maker)))
            .collect()
    });
    let text = js::slice(sys_descr, MAX_SYSTEM_DESCRIPTION_LENGTH).replace('\r', "");
    let text = js::trim(&text);
    rules
        .iter()
        .find(|(rule, _)| rule.is_match(text))
        .map(|(_, maker)| *maker)
}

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

fn given(text: Option<&str>) -> Option<&str> {
    text.map(js::trim).filter(|text| !text.is_empty())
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
    fn discovered(&self, field: &str) -> Option<(&'a str, Option<DateTime<Utc>>)> {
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

    /// The manufacturer, as the column holds it (`getStoredNetworkDeviceManufacturer`).
    pub fn manufacturer(&self) -> Option<String> {
        let is_agent = |vendor: &str| vendor.eq_ignore_ascii_case("net-snmp");
        let sys_descr = self.answered(self.sys_descr, "sysDescr");
        let sys_object_id = self.answered(self.sys_object_id, "sysObjectId");
        let from_enterprise = vendor_name(sys_object_id, sys_descr);
        let is_merakis = self
            .details
            .and_then(|details| details.get("controller")?.get("provider")?.as_str())
            == Some("meraki");
        let stored = given(self.vendor).or(is_merakis.then_some("Cisco Meraki"));
        let maker = stored
            .filter(|stored| Some(*stored) != from_enterprise && !is_agent(stored))
            .or_else(|| sys_descr.and_then(described_maker))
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
/// changed meanwhile is read again: what is written is always of what is stored. Returns how
/// many were written.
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
                let details: Option<Value> = row.try_get("discoveredDetails")?;
                let manufacturer = ManufacturerInputs {
                    vendor: vendor.as_deref(),
                    sys_descr: sys_descr.as_deref(),
                    sys_object_id: sys_object_id.as_deref(),
                    last_polled_at: row.try_get("lastSnmpSeenAt")?,
                    details: details.as_ref(),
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
    fn every_system_description_rule_compiles() {
        for (pattern, _) in DESCRIBED_MAKERS {
            assert!(Regex::new(pattern).is_ok(), "{pattern}");
        }
    }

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
            assert_eq!(described_maker(description), maker, "{description}");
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
