//! THE PARTS OF A CLOUD A MAINTENANCE EVENT IS ON (Node's `Types/OpenStack/OpenStackMaintenancePart.ts`,
//! the part the notices read).
//!
//! Linked to a cloud alone, an event is about the whole of it. Most planned work is on one host, or
//! on one availability zone being drained, so an event can name those, kept on it as JSON
//! (`openStackParts`), because an inventory row is dropped when a part stops being reported: the
//! work planned on a host has to outlive the row.

use ou_kubernetes::js_builtins::trim;
use serde::Serialize;
use serde_json::Value;

/// What a maintenance part is (`OpenStackMaintenancePartKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MaintenancePartKind {
    /// One host.
    Hypervisor,
    /// One availability zone, and so the hosts in it.
    AvailabilityZone,
}

impl MaintenancePartKind {
    /// The kind as the event keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            MaintenancePartKind::Hypervisor => "Hypervisor",
            MaintenancePartKind::AvailabilityZone => "AvailabilityZone",
        }
    }
}

/// One part a maintenance event is on (`OpenStackMaintenancePart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenancePart {
    /// The cloud, its id in lower case.
    pub open_stack_cloud_id: String,
    /// A host or a zone.
    pub kind: MaintenancePartKind,
    /// A host name or a zone name, as the inventory has it.
    pub name: String,
    /// Its region.
    pub region_name: Option<String>,
}

/// `readOpenStackMaintenanceParts`: an event's parts as kept. Event JSON is not schema-checked,
/// so every part is read for what it holds, and one that holds too little is no part.
pub fn read_maintenance_parts(value: Option<&Value>) -> Vec<MaintenancePart> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    for item in items {
        let Some(part) = item.as_object() else {
            continue;
        };
        let text = |name: &str| part.get(name).and_then(Value::as_str).map(trim);
        let (Some(cloud_id), Some(name)) = (
            text("openStackCloudId").filter(|id| !id.is_empty()),
            text("name").filter(|name| !name.is_empty()),
        ) else {
            continue;
        };
        let kind = match part.get("kind").and_then(Value::as_str) {
            Some("Hypervisor") => MaintenancePartKind::Hypervisor,
            Some("AvailabilityZone") => MaintenancePartKind::AvailabilityZone,
            _ => continue,
        };
        parts.push(MaintenancePart {
            open_stack_cloud_id: cloud_id.to_lowercase(),
            kind,
            name: name.to_string(),
            region_name: text("regionName")
                .filter(|region| !region.is_empty())
                .map(str::to_string),
        });
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maintenance_part_kind_as_str_matches_stored_names() {
        assert_eq!(MaintenancePartKind::Hypervisor.as_str(), "Hypervisor");
        assert_eq!(
            MaintenancePartKind::AvailabilityZone.as_str(),
            "AvailabilityZone"
        );
    }
}
