//! The health template of a device's maker: the OIDs and tables that say how its processor,
//! memory, temperature, power supplies or radios are doing (`SnmpVendorTemplateUtil.matchDevice`).
//!
//! `vendor_health_templates.json` is the list the Dashboard offers
//! (`packages/Common/Types/Monitor/SnmpMonitor/SnmpVendorTemplate.ts`), as a device keeps it once
//! it is saved. `RustVendorHealthTemplates.test.ts` in `packages/Common/Tests` writes it again.

use crate::device_vendor::{enterprise_number, normalize_oid};
use regex_automata::meta::Regex;
use serde::de::Error;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

/// What is read of the devices of one platform.
#[derive(Debug, Deserialize)]
pub struct VendorHealthTemplate {
    pub id: String,
    /// As a device's `snmpOids` hold them.
    pub oids: Value,
    /// As a device's `snmpTables` hold them.
    pub tables: Value,
}

/// A platform that its maker's number alone does not tell (`DeviceTemplateRule`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceRule {
    template_id: String,
    enterprise: Option<u64>,
    sys_object_id_prefix: Option<String>,
    sys_object_ids: Option<Vec<String>>,
    #[serde(default, deserialize_with = "read_pattern")]
    sys_descr_pattern: Option<Regex>,
}

fn read_pattern<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Regex>, D::Error> {
    let pattern = String::deserialize(deserializer)?;
    Regex::new(&pattern).map(Some).map_err(Error::custom)
}

impl DeviceRule {
    fn is_about(&self, sys_object_id: &str, enterprise: u64, sys_descr: &str) -> bool {
        let is_under = |arc: &String| {
            let below = sys_object_id.strip_prefix(arc.as_str());
            below.is_some_and(|below| below.is_empty() || below.starts_with('.'))
        };
        let is_one_of = |ids: &Vec<String>| ids.iter().any(|id| id == sys_object_id);
        self.enterprise.is_none_or(|number| number == enterprise)
            && self.sys_object_id_prefix.as_ref().is_none_or(is_under)
            && self.sys_object_ids.as_ref().is_none_or(is_one_of)
            && self
                .sys_descr_pattern
                .as_ref()
                .is_none_or(|pattern| pattern.is_match(sys_descr))
    }
}

#[derive(Debug, Deserialize)]
struct Catalog {
    templates: Vec<VendorHealthTemplate>,
    /// The most specific first.
    rules: Vec<DeviceRule>,
    /// The template of each maker's number, for a device that no rule is about.
    enterprises: HashMap<u64, String>,
}

static CATALOG: LazyLock<Option<Catalog>> =
    LazyLock::new(|| serde_json::from_str(include_str!("vendor_health_templates.json")).ok());

/// The template for a device that answers these `sysObjectID` and `sysDescr`.
pub fn vendor_health_template(
    sys_object_id: &str,
    sys_descr: &str,
) -> Option<&'static VendorHealthTemplate> {
    let catalog = CATALOG.as_ref()?;
    let sys_object_id = normalize_oid(sys_object_id);
    let enterprise = enterprise_number(Some(sys_object_id))?;
    let mut rules = catalog.rules.iter();
    let id = match rules.find(|rule| rule.is_about(sys_object_id, enterprise, sys_descr)) {
        Some(rule) => &rule.template_id,
        None => catalog.enterprises.get(&enterprise)?,
    };
    catalog.templates.iter().find(|template| template.id == *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Devices, each with the template that Node's `matchDevice` gives it, or none.
    const NODE_DEVICES: &str = include_str!("../tests/fixtures/node_vendor_health_devices.json");

    #[test]
    fn each_device_is_given_the_template_node_gives_it() -> Result<(), serde_json::Error> {
        let devices: Vec<Value> = serde_json::from_str(NODE_DEVICES)?;
        assert!(devices.len() > 40);
        for device in devices {
            let text = |key: &str| device[key].as_str();
            let given = vendor_health_template(
                text("sysObjectId").unwrap_or_default(),
                text("sysDescr").unwrap_or_default(),
            );
            let given = given.map(|template| template.id.as_str());
            assert_eq!(given, text("templateId"), "{device}");
        }
        Ok(())
    }
}
