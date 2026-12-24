//! What a list prints of each row: what an investigation reads, in fewer bytes than the row has
//! (`projectListRows`).

use ou_config::js_json::{js_to_string, JsObject, JsValue};

/// `field` of the object that `row` has under `name`. Null is none.
fn field_of<'r>(row: &'r JsObject, name: &str, field: &str) -> Option<&'r JsValue> {
    row.get(name)?.get(field).filter(|value| !value.is_null())
}

/// `field` of each object in the list that `row` has under `name`, with commas between.
fn joined(row: &JsObject, name: &str, field: &str) -> String {
    let list = row.get(name).and_then(JsValue::as_array);
    let values: Vec<&str> = list
        .unwrap_or_default()
        .iter()
        .map(|entry| entry.get(field).and_then(JsValue::as_str).unwrap_or(""))
        .collect();
    values.join(",")
}

/// The columns of one row, in their order.
struct Columns<'r> {
    row: &'r JsObject,
    printed: JsObject,
}

impl<'r> Columns<'r> {
    fn of(row: &'r JsObject) -> Self {
        Self {
            row,
            printed: JsObject::new(),
        }
    }

    /// The fields of these `names`, as far as the row has them.
    fn pick(self, names: &[&str]) -> Self {
        let row = self.row;
        self.pick_of(row, names)
    }

    fn pick_of(mut self, fields: &JsObject, names: &[&str]) -> Self {
        for name in names {
            if let Some(value) = fields.get(name) {
                self.printed.insert((*name).to_string(), value.clone());
            }
        }
        self
    }

    fn with(mut self, name: &str, value: JsValue) -> Self {
        self.printed.insert(name.to_string(), value);
        self
    }

    /// The row's `field` as `name`, null where it has none.
    fn renamed(self, name: &str, field: &str) -> Self {
        let value = self.row.get(field).cloned().unwrap_or_default();
        self.with(name, value)
    }

    /// `field` of the row's object `of` as `name`, null where it has none.
    fn nested(self, name: &str, of: &str, field: &str) -> Self {
        let value = field_of(self.row, of, field).cloned().unwrap_or_default();
        self.with(name, value)
    }
}

/// Nova's number for what an instance's machine does, as a word.
fn power_state(state: Option<&JsValue>) -> JsValue {
    let Some(state) = state else {
        return JsValue::Null;
    };
    JsValue::from(match js_to_string(state).as_str() {
        "0" => "NOSTATE",
        "1" => "Running",
        "3" => "Paused",
        "4" => "Shutdown",
        "6" => "Crashed",
        "7" => "Suspended",
        _ => return state.clone(),
    })
}

/// An instance's addresses in each of its networks: `payments=10.0.0.5,203.0.113.7; storage=…`.
fn addresses(row: &JsObject) -> String {
    let Some(networks) = row.get("addresses").and_then(JsValue::as_object) else {
        return String::new();
    };
    let of_each: Vec<String> = networks
        .iter()
        .map(|(network, _)| format!("{network}={}", joined(networks, &network, "addr")))
        .collect();
    of_each.join("; ")
}

fn server(row: &JsObject) -> JsObject {
    let flavor = field_of(row, "flavor", "original_name").or_else(|| field_of(row, "flavor", "id"));
    Columns::of(row)
        .pick(&["id", "name", "status"])
        .renamed("task_state", "OS-EXT-STS:task_state")
        .with(
            "power_state",
            power_state(row.get("OS-EXT-STS:power_state")),
        )
        .renamed("host", "OS-EXT-SRV-ATTR:host")
        .renamed("hypervisor", "OS-EXT-SRV-ATTR:hypervisor_hostname")
        .pick(&["host_status"])
        .renamed("availability_zone", "OS-EXT-AZ:availability_zone")
        .renamed("project_id", "tenant_id")
        .with("flavor", flavor.cloned().unwrap_or_default())
        .with("addresses", JsValue::from(addresses(row)))
        .pick(&["updated", "locked"])
        .nested("fault", "fault", "message")
        .printed
}

fn hypervisor(row: &JsObject) -> JsObject {
    let columns = Columns::of(row)
        .pick(&[
            "id",
            "hypervisor_hostname",
            "state",
            "status",
            "hypervisor_type",
            "host_ip",
        ])
        .nested("service_host", "service", "host")
        .nested("disabled_reason", "service", "disabled_reason")
        // Nova has none of these from its version 2.88 on, when capacity moved to Placement.
        .pick(&[
            "vcpus",
            "vcpus_used",
            "memory_mb",
            "memory_mb_used",
            "local_gb",
            "local_gb_used",
            "running_vms",
        ]);
    match row.get("uptime").and_then(JsValue::as_str) {
        Some(uptime) => columns.with("uptime", JsValue::from(uptime.trim())).printed,
        None => columns.printed,
    }
}

fn port(row: &JsObject) -> JsObject {
    Columns::of(row)
        .pick(&[
            "id",
            "name",
            "status",
            "admin_state_up",
            "mac_address",
            "network_id",
            "device_id",
            "device_owner",
        ])
        .renamed("host", "binding:host_id")
        .renamed("vif_type", "binding:vif_type")
        .with(
            "fixed_ips",
            JsValue::from(joined(row, "fixed_ips", "ip_address")),
        )
        .pick(&["project_id"])
        .printed
}

fn volume(row: &JsObject) -> JsObject {
    Columns::of(row)
        .pick(&["id", "name", "status", "size", "volume_type", "bootable"])
        .with(
            "attached_to",
            JsValue::from(joined(row, "attachments", "server_id")),
        )
        .pick(&["availability_zone", "migration_status", "updated_at"])
        .renamed("host", "os-vol-host-attr:host")
        .renamed("project_id", "os-vol-tenant-attr:tenant_id")
        .printed
}

/// A pool of Cinder's or of Manila's, whose room is in its capabilities.
fn pool(row: &JsObject) -> JsObject {
    let nothing = JsObject::new();
    let capabilities = row.get("capabilities").and_then(JsValue::as_object);
    Columns::of(row)
        .pick(&["name"])
        .pick_of(
            capabilities.unwrap_or(&nothing),
            &[
                "total_capacity_gb",
                "free_capacity_gb",
                "allocated_capacity_gb",
                "provisioned_capacity_gb",
                "max_over_subscription_ratio",
                "reserved_percentage",
                "total_volumes",
                "backend_state",
                "volume_backend_name",
                "share_backend_name",
                "driver_handles_share_servers",
            ],
        )
        .printed
}

fn database(row: &JsObject) -> JsObject {
    Columns::of(row)
        .pick(&[
            "id",
            "name",
            "status",
            "operating_status",
            "service_status",
            "service_status_updated",
            "task_description",
        ])
        .nested("datastore", "datastore", "type")
        .nested("version", "datastore", "version")
        .nested("flavor", "flavor", "id")
        .nested("volume_size", "volume", "size")
        .pick(&["volume_id", "server_id", "ip", "region"])
        .renamed("project_id", "tenant_id")
        .pick(&["created", "updated"])
        .nested("fault", "fault", "message")
        .printed
}

/// The fields that a list prints as its rows have them, for the lists that do only that.
fn plain_columns(route: &str) -> Option<&'static [&'static str]> {
    Some(match route {
        "server event list" => &[
            "action",
            "request_id",
            "start_time",
            "updated_at",
            "message",
            "user_id",
        ],
        "compute service list" => &[
            "id",
            "binary",
            "host",
            "zone",
            "status",
            "state",
            "updated_at",
            "disabled_reason",
            "forced_down",
        ],
        "aggregate list" => &["id", "name", "availability_zone", "hosts", "metadata"],
        "flavor list" => &[
            "id",
            "name",
            "vcpus",
            "ram",
            "disk",
            "OS-FLV-EXT-DATA:ephemeral",
            "swap",
            "os-flavor-access:is_public",
        ],
        "network agent list" => &[
            "id",
            "binary",
            "agent_type",
            "host",
            "availability_zone",
            "alive",
            "admin_state_up",
            "heartbeat_timestamp",
        ],
        "network list" => &[
            "id",
            "name",
            "status",
            "admin_state_up",
            "shared",
            "router:external",
            "project_id",
            "mtu",
            "subnets",
        ],
        "subnet list" => &[
            "id",
            "name",
            "network_id",
            "cidr",
            "ip_version",
            "gateway_ip",
            "enable_dhcp",
            "project_id",
        ],
        "floating ip list" => &[
            "id",
            "floating_ip_address",
            "fixed_ip_address",
            "status",
            "port_id",
            "router_id",
            "floating_network_id",
            "project_id",
        ],
        "ip availability list" => &[
            "network_id",
            "network_name",
            "project_id",
            "used_ips",
            "total_ips",
        ],
        "volume service list" => &[
            "binary",
            "host",
            "zone",
            "status",
            "state",
            "updated_at",
            "backend_state",
            "disabled_reason",
            "replication_status",
            "frozen",
        ],
        "volume backup list" => &[
            "id",
            "name",
            "volume_id",
            "status",
            "size",
            "is_incremental",
            "fail_reason",
            "project_id",
            "created_at",
            "updated_at",
        ],
        "image list" => &[
            "id",
            "name",
            "status",
            "visibility",
            "disk_format",
            "container_format",
            "size",
            "owner",
            "created_at",
            "updated_at",
        ],
        "endpoint list" => &[
            "id",
            "region_id",
            "interface",
            "service_id",
            "url",
            "enabled",
        ],
        "service list" => &["id", "name", "type", "enabled", "description"],
        "region list" => &["id", "description", "parent_region_id"],
        "project list" => &[
            "id",
            "name",
            "domain_id",
            "enabled",
            "parent_id",
            "description",
        ],
        "domain list" => &["id", "name", "enabled", "description"],
        "share list" => &[
            "id",
            "name",
            "status",
            "task_state",
            "access_rules_status",
            "size",
            "share_proto",
            "share_type",
            "share_type_name",
            "host",
            "availability_zone",
            "share_network_id",
            "share_server_id",
            "replication_type",
            "has_replicas",
            "progress",
            "project_id",
            "created_at",
        ],
        "zone list" => &[
            "id",
            "name",
            "type",
            "status",
            "action",
            "serial",
            "ttl",
            "pool_id",
            "masters",
            "project_id",
            "created_at",
            "updated_at",
            "transferred_at",
        ],
        "recordset list" => &[
            "id",
            "name",
            "type",
            "records",
            "status",
            "action",
            "ttl",
            "created_at",
            "updated_at",
        ],
        _ => return None,
    })
}

fn columns_of(route: &str, row: &JsObject) -> JsObject {
    let columns = Columns::of(row);
    match route {
        "server list" => server(row),
        "hypervisor list" => hypervisor(row),
        "port list" => port(row),
        "volume list" => volume(row),
        "volume backend pool list" | "share pool list" => pool(row),
        "database instance list" => database(row),
        "resource provider list" => {
            columns
                .renamed("id", "uuid")
                .pick(&[
                    "name",
                    "generation",
                    "parent_provider_uuid",
                    "root_provider_uuid",
                ])
                .printed
        }
        "router list" => {
            columns
                .pick(&["id", "name", "status", "admin_state_up", "ha"])
                .nested("external_network", "external_gateway_info", "network_id")
                .pick(&["project_id"])
                .printed
        }
        "volume snapshot list" => {
            columns
                .pick(&[
                    "id",
                    "name",
                    "volume_id",
                    "status",
                    "size",
                    "created_at",
                    "updated_at",
                ])
                .renamed("project_id", "os-extended-snapshot-attributes:project_id")
                .renamed("progress", "os-extended-snapshot-attributes:progress")
                .printed
        }
        _ => match plain_columns(route) {
            Some(names) => columns.pick(names).printed,
            // Of Swift's containers and Manila's services every field is one.
            None => row.clone(),
        },
    }
}

/// Nova's zones hold their hosts and those their services: one row for each service on a host,
/// which is what a zone's health is made of (`flattenAvailabilityZones`).
fn zone_rows(zone: &JsObject) -> Vec<JsObject> {
    let of_zone = Columns::of(zone)
        .renamed("zone", "zoneName")
        .nested("zone_available", "zoneState", "available")
        .printed;
    let mut rows = Vec::new();
    let hosts = zone.get("hosts").and_then(JsValue::as_object);
    for (host, services) in hosts.into_iter().flat_map(JsObject::iter) {
        let services = services.as_object();
        for (service, state) in services.into_iter().flat_map(JsObject::iter) {
            let of_service = |field: &str| state.get(field).cloned().unwrap_or_default();
            let mut row = of_zone.clone();
            for (name, value) in [
                ("host", JsValue::from(host.as_str())),
                ("service", JsValue::from(service)),
                ("available", of_service("available")),
                ("active", of_service("active")),
                ("updated_at", of_service("updated_at")),
            ] {
                row.insert(name.to_string(), value);
            }
            rows.push(row);
        }
    }
    if rows.is_empty() {
        rows.push(of_zone);
    }
    rows
}

/// The `rows` of the list that `route` reads, with the columns it prints.
pub(super) fn project_list_rows(route: &str, rows: &[JsValue]) -> Vec<JsValue> {
    let rows = rows.iter().filter_map(JsValue::as_object);
    if route == "availability zone list" {
        rows.flat_map(zone_rows).map(JsValue::Object).collect()
    } else {
        rows.map(|row| JsValue::Object(columns_of(route, row)))
            .collect()
    }
}

#[cfg(test)]
mod tests;
