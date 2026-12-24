//! What a poll sets up of its device: the name that the device gives itself, which the site
//! assignment rules read, and the health template of its maker, for a device that takes it by
//! itself ("Auto-Apply Vendor Health Template").
//!
//! Both are written the way a person writes them, so the device's hooks run: it is put in its
//! site, the alert policies of that site watch it, and it is asked for its new OIDs at once.

use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_network_events::vendor_health_template::vendor_health_template;
use serde_json::{json, Value};
use uuid::Uuid;

/// What a device holds of what a poll sets up, and what it said of itself in that poll.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DeviceSetup<'a> {
    pub(crate) device_id: Uuid,
    pub(crate) held_name: Option<&'a str>,
    /// Whether it takes its maker's OIDs, and its tables: it has none, and is to be given them.
    pub(crate) takes_oids: bool,
    pub(crate) takes_tables: bool,
    pub(crate) sys_name: Option<&'a str>,
    pub(crate) sys_object_id: Option<&'a str>,
    pub(crate) sys_descr: Option<&'a str>,
}

impl DeviceSetup<'_> {
    /// Writes what the device does not hold yet. A failure is logged: the poll itself is stored
    /// already, and the next one finds the same to write.
    pub(crate) async fn write(self, service: &PgService) {
        let data = self.missing();
        let Some(table) = find_table("NetworkDevice").filter(|_| !data.is_empty()) else {
            return;
        };
        let root = InteractionProps::root();
        let written = service.update_one_by_id(table, self.device_id, data, None, &root);
        if let Err(err) = written.await {
            tracing::error!(
                "What network device {} said of itself in its poll was not set up: {err}",
                self.device_id
            );
        }
    }

    fn missing(&self) -> PgRow {
        let mut data = PgRow::new();
        if let Some(name) = self.sys_name.filter(|name| self.held_name != Some(*name)) {
            data.insert("sysName".to_string(), json!(name));
        }
        let object_id = self
            .sys_object_id
            .filter(|_| self.takes_oids || self.takes_tables);
        let template =
            object_id.and_then(|id| vendor_health_template(id, self.sys_descr.unwrap_or_default()));
        if let Some(template) = template {
            for (column, is_taken, list) in [
                ("snmpOids", self.takes_oids, &template.oids),
                ("snmpTables", self.takes_tables, &template.tables),
            ] {
                if is_taken && list.as_array().is_some_and(|list| !list.is_empty()) {
                    data.insert(column.to_string(), Value::clone(list));
                }
            }
        }
        data
    }
}
