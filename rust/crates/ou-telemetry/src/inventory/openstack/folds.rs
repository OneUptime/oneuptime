//! What each series of the OpenStack exporter (and of a probe that reads the cloud itself)
//! says of one part of the cloud: Node's `bufferOpenStackSnapshotMetric` and its folds.
//!
//! The exporter's labels are read as they are sent. A reading that always sends a label
//! takes back what an earlier one said when the label is empty now (a volume that is
//! detached, a router without a gateway): those facts are written as `null`. One that may
//! leave a label out for another reason says nothing then.

use super::{
    iso, keep, kind, regional, service, CloudSnapshot, Part, PlacementReading, REGION_ATTRIBUTE,
    SCRAPE_UP_METRIC, STATUS_DOWN, STATUS_STOPPED, STATUS_UP,
};
use crate::inventory::js::{js_number, js_number_value, js_parse_float};
use crate::inventory::snapshot::Reading;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

pub(super) const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;
pub(super) const BYTES_PER_MIB: f64 = 1024.0 * 1024.0;

/// `OPENSTACK_DNS_STATUS_ACTIVE`.
const DNS_STATUS_ACTIVE: &str = "ACTIVE";

/// `OPENSTACK_BARE_METAL_IN_MAINTENANCE`.
const BARE_METAL_IN_MAINTENANCE: &str = "maintenance";
/// `OPENSTACK_BARE_METAL_IN_SERVICE`.
const BARE_METAL_IN_SERVICE: &str = "in service";

/// `OPENSTACK_SWIFT_RECON_SERVERS_FACT`, and the facts that go with it.
const SWIFT_RECON_SERVERS: &str = "reconServers";
const SWIFT_RECON_NOT_ANSWERING: &str = "reconServersNotAnswering";
const SWIFT_RECON_RINGS_DIFFERING: &str = "reconRingsDiffering";
const SWIFT_RECON_OLDEST_REPLICATION: &str = "reconOldestReplicationSeconds";

/// `ROUTER_AGENTS_REPORTED_TO_MS`: a router's agents are said to be seen to these many
/// milliseconds, so a row is not written every time they are.
const ROUTER_AGENTS_REPORTED_TO_MS: i64 = 5 * 60 * 1000;

/// What `isOpenStackBareMetalNodeInError` reads.
fn is_bare_metal_error(status: Option<&str>) -> bool {
    matches!(
        status,
        Some(
            "deploy failed"
                | "clean failed"
                | "inspect failed"
                | "adopt failed"
                | "rescue failed"
                | "unrescue failed"
                | "service failed"
                | "error"
        )
    )
}

/// `isOpenStackBareMetalNodeId`: Ironic's nodes are hosts named by a UUID.
fn is_bare_metal_node_id(host: &str) -> bool {
    host.len() == 36
        && host.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `OPENSTACK_API_UP_METRIC_NAMES`: the service each "is its API answering" series is of.
fn api_up_service(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "openstack_identity_up" => service::IDENTITY,
        "openstack_nova_up" => service::COMPUTE,
        "openstack_placement_up" => service::PLACEMENT,
        "openstack_neutron_up" => service::NETWORK,
        "openstack_cinder_up" => service::VOLUME,
        "openstack_glance_up" => service::IMAGE,
        "openstack_cloudkitty_up" => service::RATING,
        "openstack_ironic_up" => service::BARE_METAL,
        "openstack_heat_up" => service::ORCHESTRATION,
        "openstack_container_infra_up" => service::CONTAINER_INFRA,
        "openstack_sharev2_up" => service::SHARED_FILE_SYSTEMS,
        "openstack_loadbalancer_up" => service::LOAD_BALANCER,
        "openstack_designate_up" => service::DNS,
        "openstack_gnocchi_up" => service::METRIC,
        "openstack_object_store_up" => service::OBJECT_STORE,
        "openstack_barbican_up" => service::KEY_MANAGER,
        "openstack_trove_up" => service::DATABASE,
        _ => return None,
    })
}

/// `FACTS_ON_AN_API_ROW`: the series that say one number of a whole service.
fn api_row_fact(metric: &str) -> Option<(&'static str, &'static str)> {
    Some(match metric {
        "openstack_object_store_recon_servers" => (service::OBJECT_STORE, SWIFT_RECON_SERVERS),
        "openstack_object_store_recon_servers_not_answering" => {
            (service::OBJECT_STORE, SWIFT_RECON_NOT_ANSWERING)
        }
        "openstack_object_store_recon_rings_differing" => {
            (service::OBJECT_STORE, SWIFT_RECON_RINGS_DIFFERING)
        }
        "openstack_object_store_recon_oldest_replication_seconds" => {
            (service::OBJECT_STORE, SWIFT_RECON_OLDEST_REPLICATION)
        }
        "openstack_barbican_secrets" => (service::KEY_MANAGER, "secretCount"),
        "openstack_barbican_orders" => (service::KEY_MANAGER, "orderCount"),
        "openstack_barbican_containers" => (service::KEY_MANAGER, "containerCount"),
        "openstack_gnocchi_status_measures_to_process" => (service::METRIC, "measuresToProcess"),
        "openstack_gnocchi_status_metric_having_measures_to_process" => {
            (service::METRIC, "metricsWithMeasures")
        }
        "openstack_gnocchi_status_metricd_processors" => (service::METRIC, "metricdProcessors"),
        _ => return None,
    })
}

/// `SERVICE_FAMILY_BY_METRIC`: whose workers each agent series lists.
fn worker_family(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "openstack_nova_agent_state" => service::COMPUTE,
        "openstack_neutron_agent_state" => service::NETWORK,
        "openstack_cinder_agent_state" => service::VOLUME,
        "openstack_heat_agent_state" => service::ORCHESTRATION,
        "openstack_container_infra_agent_state" => service::CONTAINER_INFRA,
        "openstack_ironic_agent_state" => service::BARE_METAL,
        "openstack_sharev2_agent_state" => service::SHARED_FILE_SYSTEMS,
        "openstack_designate_agent_state" => service::DNS,
        _ => return None,
    })
}

/// Whether a reading says what a quota holds of a resource, or allows.
#[derive(Debug, Clone, Copy, PartialEq)]
enum QuotaSide {
    Used,
    Limit,
}

/// `NAMED_QUOTA_METRICS`: the quota series whose name says which side it is.
fn named_quota(metric: &str) -> Option<(&'static str, QuotaSide)> {
    Some(match metric {
        "openstack_nova_limits_instances_used" => ("instances", QuotaSide::Used),
        "openstack_nova_limits_instances_max" => ("instances", QuotaSide::Limit),
        "openstack_nova_limits_vcpus_used" => ("cores", QuotaSide::Used),
        "openstack_nova_limits_vcpus_max" => ("cores", QuotaSide::Limit),
        "openstack_nova_limits_memory_used" => ("ramMib", QuotaSide::Used),
        "openstack_nova_limits_memory_max" => ("ramMib", QuotaSide::Limit),
        "openstack_cinder_limits_volume_used_gb" => ("gigabytes", QuotaSide::Used),
        "openstack_cinder_limits_volume_max_gb" => ("gigabytes", QuotaSide::Limit),
        _ => return None,
    })
}

/// `TYPED_QUOTA_METRICS`: the quota series whose `type` label says which side it is.
fn typed_quota(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "openstack_neutron_quota_network" => "networks",
        "openstack_neutron_quota_port" => "ports",
        "openstack_neutron_quota_floatingip" => "floatingIps",
        _ => return None,
    })
}

/// `PLACEMENT_RESOURCE_METRIC_NAMES`.
fn is_placement_metric(metric: &str) -> bool {
    matches!(
        metric,
        "openstack_placement_resource_total"
            | "openstack_placement_resource_reserved"
            | "openstack_placement_resource_allocation_ratio"
            | "openstack_placement_resource_usage"
    )
}

/// `NOVA_HOST_HOLDS_METRIC_NAMES`: what Nova says a host has.
fn is_nova_host_holds_metric(metric: &str) -> bool {
    matches!(
        metric,
        "openstack_nova_vcpus_available"
            | "openstack_nova_memory_available_bytes"
            | "openstack_nova_local_storage_available_bytes"
    )
}

/// `INSTANCE_STATUS_LABELS`: the labels of an instance's series that are not labels
/// somebody gave the instance.
fn is_instance_status_label(key: &str) -> bool {
    matches!(
        key,
        "id" | "uuid"
            | "status"
            | "name"
            | "tenant_id"
            | "user_id"
            | "address_ipv4"
            | "address_ipv6"
            | "host_id"
            | "hypervisor_hostname"
            | "availability_zone"
            | "flavor_id"
            | "instance_libvirt"
            | "updated_at"
            | "task_state"
            | "fault_message"
            | "image_id"
            | "network_names"
            | "openstack_service"
            | "openstack.region.name"
            | "openstack_region"
            | "instance"
            | "job"
    )
}

/// `getOpenStackQuotaFactKey`.
fn quota_fact_key(resource: &str, region: Option<&str>) -> String {
    format!("quota:{resource}:{}", region.unwrap_or("default"))
}

/// `getNetworkNames`: a JSON list of names; none for anything else.
fn network_names(label: Option<&str>) -> Value {
    label
        .and_then(|label| serde_json::from_str::<Vec<String>>(label).ok())
        .map_or(Value::Null, Value::from)
}

/// `getIdListLabel`: ids with commas between them. A list that did not fit its label ends in
/// an ellipsis, and the id it cuts is left out.
fn id_list(label: Option<&str>) -> Value {
    Value::from(
        label
            .unwrap_or("")
            .split(',')
            .filter(|id| !id.is_empty() && !id.ends_with('…'))
            .collect::<Vec<_>>(),
    )
}

/// One reading, and what is read of it again and again.
#[derive(Debug, Clone, Copy)]
struct Point<'r, 'a> {
    reading: &'r Reading<'a>,
    region: Option<&'a str>,
}

impl<'a> Point<'_, 'a> {
    fn label(&self, key: &str) -> Option<&'a str> {
        self.reading.label(key)
    }

    /// `toNumberOrNull(getLabel(...))`.
    fn number(&self, key: &str) -> Option<f64> {
        self.label(key).and_then(js_parse_float)
    }

    fn at(&self) -> DateTime<Utc> {
        self.reading.observed_at
    }

    fn value(&self) -> f64 {
        self.reading.value
    }
}

impl CloudSnapshot {
    /// What a scrape of the exporter says of a service every cloud runs.
    pub(super) fn fold_scrape(&mut self, service: &str, reading: &Reading<'_>) {
        let point = Point {
            reading,
            region: reading.label(REGION_ATTRIBUTE),
        };
        let is_up = (reading.metric == SCRAPE_UP_METRIC).then_some(reading.value > 0.0);
        let is_duration = reading.metric == super::SCRAPE_DURATION_METRIC;
        if is_up.is_none() && !is_duration {
            return;
        }
        let api = self.api(&point, service);
        match is_up {
            Some(is_up) => {
                api.tell("scrapeFailed", Value::Bool(!is_up));
                if !is_up {
                    api.set_status(Some(STATUS_DOWN), point.at());
                }
            }
            None => api.tell("collectionSeconds", js_number_value(reading.value)),
        }
    }

    /// A reading of the exporter's own series.
    pub(super) fn fold(&mut self, reading: &Reading<'_>) {
        let point = &Point {
            reading,
            region: reading.label(REGION_ATTRIBUTE),
        };
        let metric = reading.metric;
        if let Some(service) = api_up_service(metric) {
            return self.fold_api_up(point, service);
        }
        if let Some((service, fact)) = api_row_fact(metric) {
            return self.fold_api_fact(point, service, fact);
        }
        if let Some(family) = worker_family(metric) {
            return self.fold_worker(point, family);
        }
        if let Some((resource, side)) = named_quota(metric) {
            return self.fold_quota(point, resource, side);
        }
        if let Some(resource) = typed_quota(metric) {
            return match point.label("type") {
                Some("used") => self.fold_quota(point, resource, QuotaSide::Used),
                Some("limit") => self.fold_quota(point, resource, QuotaSide::Limit),
                _ => {}
            };
        }
        match metric {
            "openstack_placement_resource_total"
            | "openstack_placement_resource_reserved"
            | "openstack_placement_resource_allocation_ratio"
            | "openstack_placement_resource_usage"
            | "openstack_nova_vcpus_available"
            | "openstack_nova_vcpus_used"
            | "openstack_nova_memory_available_bytes"
            | "openstack_nova_memory_used_bytes"
            | "openstack_nova_local_storage_available_bytes"
            | "openstack_nova_local_storage_used_bytes"
            | "openstack_nova_running_vms" => self.fold_host(point),
            "openstack_cinder_pool_capacity_total_gb"
            | "openstack_cinder_pool_capacity_free_gb" => {
                self.fold_storage_pool(point);
            }
            "openstack_neutron_network_ip_availabilities_total"
            | "openstack_neutron_network_ip_availabilities_used" => self.fold_addresses(point),
            "openstack_nova_server_status" => self.fold_instance(point),
            "openstack_nova_flavor" => self.fold_flavor(point),
            "openstack_placement_flavor_fits" => self.fold_flavor_fits(point),
            "openstack_cinder_volume_gb" => self.fold_volume(point),
            "openstack_cinder_snapshot_gb" => self.fold_snapshot(point),
            "openstack_cinder_backup_gb" => self.fold_backup(point),
            "openstack_glance_image_bytes" | "openstack_glance_image_created_at" => {
                self.fold_image(point);
            }
            "openstack_neutron_network" => self.fold_network(point),
            "openstack_neutron_subnet" => self.fold_subnet(point),
            "openstack_neutron_router" => self.fold_router(point),
            "openstack_neutron_l3_agent_of_router" => self.fold_agent_of_router(point),
            "openstack_neutron_floating_ip" => self.fold_floating_ip(point),
            "openstack_identity_project_info" => self.fold_project(point),
            "openstack_identity_domain_info" => self.fold_domain(point),
            "openstack_cloudkitty_rated" => self.fold_rated(point),
            "openstack_heat_stack_status" => self.fold_stack(point),
            "openstack_container_infra_cluster_status" => self.fold_container_cluster(point),
            "openstack_sharev2_share_gb" | "openstack_sharev2_share_status" => {
                self.fold_share(point);
            }
            "openstack_loadbalancer_loadbalancer_status" => self.fold_load_balancer(point),
            "openstack_loadbalancer_pool_status" => self.fold_load_balancer_pool(point),
            "openstack_loadbalancer_amphora_status" => self.fold_amphora(point),
            "openstack_loadbalancer_listener_status" => self.fold_listener(point),
            "openstack_loadbalancer_member_status" => self.fold_member(point),
            "openstack_designate_zone_status" => self.fold_dns_zone(point),
            "openstack_designate_recordsets" => self.fold_dns_zone_recordsets(point),
            "openstack_designate_recordsets_status" => self.fold_dns_recordset(point),
            "openstack_object_store_bytes" | "openstack_object_store_objects" => {
                self.fold_object_container(point);
            }
            "openstack_trove_instance_status"
            | "openstack_trove_instance_volume_size_gb"
            | "openstack_trove_instance_volume_used_gb" => self.fold_database_instance(point),
            "openstack_ironic_node" => self.fold_bare_metal_node(point),
            "openstack_ironic_node_provision_updated_at" => {
                self.fold_bare_metal_time(point, "provisionUpdatedAt");
            }
            "openstack_ironic_node_updated_at" => self.fold_bare_metal_time(point, "nodeUpdatedAt"),
            _ => {}
        }
    }

    /// The part a reading names by its `id_label`, with its name, its region and the
    /// project `project_label` holds. None for a reading that names none.
    fn part_of(
        &mut self,
        point: &Point<'_, '_>,
        kind: &'static str,
        id_label: &str,
        project_label: Option<&str>,
    ) -> Option<&mut Part> {
        let id = point.label(id_label)?;
        let part = self.part(kind, id, point.at());
        keep(&mut part.name, point.label("name"));
        keep(&mut part.region_name, point.region);
        if let Some(project_label) = project_label {
            keep(&mut part.openstack_project_id, point.label(project_label));
        }
        Some(part)
    }

    /// A service's own row.
    fn api(&mut self, point: &Point<'_, '_>, service: &str) -> &mut Part {
        let part = self.part(kind::API, &regional(point.region, service), point.at());
        keep(&mut part.name, Some(service));
        keep(&mut part.region_name, point.region);
        part
    }

    /// `foldApiUp` of the exporter's own series.
    fn fold_api_up(&mut self, point: &Point<'_, '_>, service: &str) {
        let is_up = point.value() > 0.0;
        let api = self.api(point, service);
        api.set_status(
            Some(if is_up { STATUS_UP } else { STATUS_DOWN }),
            point.at(),
        );
        // A read that did not list the service's parts says nothing of which are gone.
        if point.label("vouches_for_rows") == Some("false") {
            return;
        }
        api.tell_number("refreshCycleMinutes", point.number("refresh_cycle_minutes"));
        if is_up {
            api.tell("vouchedAt", iso(point.at()));
        }
    }

    fn fold_api_fact(&mut self, point: &Point<'_, '_>, service: &str, fact: &str) {
        let api = self.api(point, service);
        api.tell(fact, js_number_value(point.value()));
        if fact == SWIFT_RECON_SERVERS && point.value() == 0.0 {
            for fact in [
                SWIFT_RECON_NOT_ANSWERING,
                SWIFT_RECON_RINGS_DIFFERING,
                SWIFT_RECON_OLDEST_REPLICATION,
            ] {
                api.tell(fact, Value::Null);
            }
        }
    }

    /// `foldServiceState`: one worker of a service on one host.
    fn fold_worker(&mut self, point: &Point<'_, '_>, family: &'static str) {
        let (Some(host), Some(binary)) = (point.label("hostname"), point.label("service")) else {
            return;
        };
        let part = self.part(
            kind::SERVICE,
            &regional(point.region, &format!("{family}/{host}/{binary}")),
            point.at(),
        );
        keep(&mut part.name, Some(binary));
        keep(&mut part.region_name, point.region);
        keep(
            &mut part.availability_zone,
            point
                .label("zone")
                .or_else(|| point.label("availability_zone")),
        );
        if family == service::COMPUTE {
            keep(&mut part.hypervisor_name, Some(host));
        }
        let forced_down = point.label("forced_down");
        let is_alive = point.value() > 0.0;
        part.set_status(
            Some(if point.label("state") == Some(STATUS_STOPPED) {
                STATUS_STOPPED
            } else if is_alive && forced_down != Some("true") {
                STATUS_UP
            } else {
                STATUS_DOWN
            }),
            point.at(),
        );
        if family == service::COMPUTE {
            part.tell(
                "forcedDown",
                forced_down.map_or(Value::Null, |label| Value::Bool(label == "true")),
            );
        }
        if let Some(admin_state) = point.label("adminState") {
            part.admin_state = Some(admin_state.to_string());
        }
        if let Some(reason) = point.label("disabledReason") {
            part.disabled_reason = Some(reason.to_string());
        }
        part.tell_if_said("family", Some(family));
        part.tell_if_said("host", Some(host));
        let agent_id = point.label("id").or_else(|| point.label("uuid"));
        part.tell_if_said("agentId", agent_id);
        if let Some(agent_id) =
            agent_id.filter(|_| matches!(family, service::NETWORK | service::ORCHESTRATION))
        {
            part.agent_records.insert(agent_id.to_string(), is_alive);
        }
        if binary == "neutron-dhcp-agent" {
            part.tell_number("dhcpNetworkCount", point.number("dhcp_network_count"));
        }
    }

    /// A host's reading: a hypervisor's, or an Ironic node's that Placement counts by a
    /// resource class of its own.
    fn fold_host(&mut self, point: &Point<'_, '_>) {
        let Some(host) = point.label("hostname") else {
            return;
        };
        let resource = point.label("resourcetype");
        let metric = point.reading.metric;
        if is_bare_metal_node_id(host) {
            // `isBareMetalNodeReading`.
            let is_a_node_s = if is_placement_metric(metric) {
                resource.is_some_and(|resource| resource.starts_with("CUSTOM_"))
            } else {
                !is_nova_host_holds_metric(metric) || point.value() <= 0.0
            };
            if is_a_node_s {
                if let Some(resource) = resource {
                    let part = self.part(
                        kind::PLACEMENT_PROVIDER,
                        &regional(point.region, host),
                        point.at(),
                    );
                    keep(&mut part.name, Some(host));
                    keep(&mut part.region_name, point.region);
                    read_placement(part, metric, resource, point.value());
                }
                return;
            }
        }
        self.fold_hypervisor(point, host, resource);
    }

    fn fold_hypervisor(&mut self, point: &Point<'_, '_>, host: &str, resource: Option<&str>) {
        let part = self.part(kind::HYPERVISOR, &regional(point.region, host), point.at());
        keep(&mut part.name, Some(host));
        keep(&mut part.region_name, point.region);
        keep(&mut part.hypervisor_name, Some(host));
        keep(
            &mut part.availability_zone,
            point.label("availability_zone"),
        );
        let metric = point.reading.metric;
        if is_placement_metric(metric) {
            if let Some(resource) = resource {
                read_placement(part, metric, resource, point.value());
            }
            return;
        }
        part.tell_text("aggregates", point.label("aggregates"));
        let value = Some(point.value());
        match metric {
            "openstack_nova_running_vms" => part.instance_count = value,
            "openstack_nova_vcpus_used" => {
                part.vcpu_allocated = value;
                part.nova.vcpus_used = value;
            }
            "openstack_nova_vcpus_available" => part.nova.vcpus_available = value,
            "openstack_nova_memory_used_bytes" => part.memory_allocated_bytes = value,
            "openstack_nova_memory_available_bytes" => part.nova.memory_available_bytes = value,
            "openstack_nova_local_storage_used_bytes" => part.disk_allocated_bytes = value,
            "openstack_nova_local_storage_available_bytes" => {
                part.nova.disk_available_bytes = value;
            }
            _ => {}
        }
    }

    fn fold_instance(&mut self, point: &Point<'_, '_>) {
        let id_label = if point.label("uuid").is_some() {
            "uuid"
        } else {
            "id"
        };
        let Some(part) = self.part_of(point, kind::INSTANCE, id_label, Some("tenant_id")) else {
            return;
        };
        keep(
            &mut part.availability_zone,
            point.label("availability_zone"),
        );
        if let Some(hypervisor) = point.label("hypervisor_hostname") {
            part.hypervisor_name = Some(hypervisor.to_string());
        }
        part.set_status(point.label("status"), point.at());
        for (fact, label) in [
            ("flavorId", "flavor_id"),
            ("userId", "user_id"),
            ("addressIpv4", "address_ipv4"),
            ("addressIpv6", "address_ipv6"),
            ("libvirtName", "instance_libvirt"),
        ] {
            part.tell_if_said(fact, point.label(label));
        }
        // Only a probe that reads the cloud itself says when Nova last changed it, and it
        // says the rest of these every time.
        if let Some(updated_at) = point.label("updated_at") {
            part.tell("updatedAt", Value::from(updated_at));
            for (fact, label) in [
                ("taskState", "task_state"),
                ("faultMessage", "fault_message"),
                ("imageId", "image_id"),
                ("addressIpv4", "address_ipv4"),
                ("addressIpv6", "address_ipv6"),
            ] {
                part.tell_text(fact, point.label(label));
            }
            part.tell("networkNames", network_names(point.label("network_names")));
        }
        let mut labels = Map::new();
        for attribute in point.reading.labels {
            if is_instance_status_label(&attribute.key) {
                continue;
            }
            if let Some(value) = point.label(&attribute.key) {
                labels.insert(attribute.key.clone(), Value::from(value));
            }
        }
        part.tell("labels", Value::Object(labels));
    }

    fn fold_flavor(&mut self, point: &Point<'_, '_>) {
        let Some(id) = point.label("id") else {
            return;
        };
        let part = self.part(kind::FLAVOR, &regional(point.region, id), point.at());
        keep(&mut part.name, point.label("name"));
        keep(&mut part.region_name, point.region);
        part.vcpu_capacity = point.number("vcpus");
        part.memory_capacity_bytes = point.number("ram").map(|mib| mib * BYTES_PER_MIB);
        part.disk_capacity_bytes = point.number("disk").map(|gib| gib * BYTES_PER_GIB);
        part.tell_flag("isPublic", point.label("is_public"));
        if let Some(resources) = point.label("placement_resources") {
            part.tell("placementResources", Value::from(resources));
            part.tell_text("placementRequired", point.label("placement_required"));
            part.tell_text("placementForbidden", point.label("placement_forbidden"));
            part.tell(
                "isDisabled",
                point
                    .label("is_disabled")
                    .map_or(Value::Null, |_| Value::Bool(true)),
            );
        }
    }

    /// `foldFlavorFits`: how many more instances of a flavor Placement has room for, in the
    /// region, and in each zone and aggregate.
    fn fold_flavor_fits(&mut self, point: &Point<'_, '_>) {
        let Some(id) = point.label("flavor_id") else {
            return;
        };
        let part = self.part(kind::FLAVOR, &regional(point.region, id), point.at());
        keep(&mut part.name, point.label("flavor"));
        keep(&mut part.region_name, point.region);
        let answer = part.placement_answer.get_or_insert_with(Default::default);
        let fits = js_number_value(point.value());
        let name = point.label("scope_name").unwrap_or("").to_string();
        match point.label("scope") {
            Some("region") => {
                answer.asked_at = point.label("asked_at").map(str::to_string);
                answer.region = Map::from_iter([
                    ("fits".to_string(), fits),
                    (
                        "askedAt".to_string(),
                        point.label("asked_at").map_or(Value::Null, Value::from),
                    ),
                    (
                        "hostsWithRoom".to_string(),
                        point
                            .number("hosts_with_room")
                            .map_or(Value::Null, js_number_value),
                    ),
                    (
                        "isCapped".to_string(),
                        Value::Bool(point.label("is_capped") == Some("true")),
                    ),
                ]);
            }
            Some("zone") => {
                answer.by_zone.insert(name, fits);
            }
            Some("aggregate") => {
                answer.by_aggregate.insert(name, fits);
            }
            _ => {}
        }
    }

    fn fold_volume(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::VOLUME, "id", Some("tenant_id")) else {
            return;
        };
        keep(
            &mut part.availability_zone,
            point.label("availability_zone"),
        );
        part.set_status(point.label("status"), point.at());
        part.disk_capacity_bytes = Some(point.value() * BYTES_PER_GIB);
        part.tell_if_said("volumeType", point.label("volume_type"));
        part.tell_text("attachedToInstance", point.label("server_id"));
        if point.label("updated_at").is_some() {
            part.tell_text("pool", point.label("pool"));
            part.tell_text("imageId", point.label("image_id"));
        } else {
            part.tell_if_said("pool", point.label("pool"));
        }
        part.tell_flag("isBootable", point.label("bootable"));
        part.tell_if_said("updatedAt", point.label("updated_at"));
    }

    fn fold_snapshot(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::SNAPSHOT, "id", Some("tenant_id")) else {
            return;
        };
        part.set_status(point.label("status"), point.at());
        part.disk_capacity_bytes = Some(point.value() * BYTES_PER_GIB);
        part.tell_if_said("volumeId", point.label("volume_id"));
        part.tell_if_said("createdAt", point.label("created_at"));
        part.tell_if_said("updatedAt", point.label("updated_at"));
    }

    fn fold_backup(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::BACKUP, "id", Some("tenant_id")) else {
            return;
        };
        keep(
            &mut part.availability_zone,
            point.label("availability_zone"),
        );
        part.set_status(point.label("status"), point.at());
        part.disk_capacity_bytes = Some(point.value() * BYTES_PER_GIB);
        part.tell_if_said("volumeId", point.label("volume_id"));
        part.tell_flag("isIncremental", point.label("is_incremental"));
        part.tell_if_said("updatedAt", point.label("updated_at"));
    }

    fn fold_storage_pool(&mut self, point: &Point<'_, '_>) {
        let Some(name) = point.label("name") else {
            return;
        };
        let part = self.part(
            kind::STORAGE_POOL,
            &regional(point.region, name),
            point.at(),
        );
        keep(&mut part.name, Some(name));
        keep(&mut part.region_name, point.region);
        for (fact, label) in [
            ("backend", "volume_backend_name"),
            ("vendor", "vendor_name"),
            ("storageProtocol", "storage_protocol"),
            ("cephFsid", "ceph_fsid"),
            ("cephPool", "ceph_pool"),
        ] {
            part.tell_if_said(fact, point.label(label));
        }
        let bytes = point.value() * BYTES_PER_GIB;
        if point.reading.metric == "openstack_cinder_pool_capacity_total_gb" {
            part.disk_capacity_bytes = Some(bytes);
        } else {
            part.tell("freeBytes", js_number_value(bytes));
        }
    }

    fn fold_image(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::IMAGE, "id", Some("tenant_id")) else {
            return;
        };
        if point.reading.metric == "openstack_glance_image_created_at" {
            part.set_status(point.label("status"), point.at());
            part.tell_if_said("visibility", point.label("visibility"));
            part.tell_flag("isHidden", point.label("hidden"));
            part.tell_flag("isProtected", point.label("protected"));
            part.tell("createdAtSeconds", js_number_value(point.value()));
        } else {
            part.disk_capacity_bytes = Some(point.value());
        }
        part.tell_if_said("imageType", point.label("image_type"));
    }

    fn fold_network(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::NETWORK, "id", Some("tenant_id")) else {
            return;
        };
        part.set_status(point.label("status"), point.at());
        part.tell_flag("isExternal", point.label("is_external"));
        part.tell_flag("isShared", point.label("is_shared"));
        part.tell_if_said("networkType", point.label("provider_network_type"));
        part.tell_if_said("physicalNetwork", point.label("provider_physical_network"));
        if let Some(mtu) = point.number("mtu") {
            part.tell("mtu", js_number_value(mtu));
        }
        let agents = point.label("dhcp_agent_ids");
        part.tell(
            "dhcpAgentIds",
            agents.map_or(Value::Null, |agents| id_list(Some(agents))),
        );
    }

    /// `foldIpAvailability`: one subnet's addresses, on its network's row.
    fn fold_addresses(&mut self, point: &Point<'_, '_>) {
        let Some(network_id) = point.label("network_id") else {
            return;
        };
        let part = self.part(kind::NETWORK, network_id, point.at());
        keep(&mut part.name, point.label("network_name"));
        keep(&mut part.region_name, point.region);
        keep(&mut part.openstack_project_id, point.label("project_id"));
        let cidr = point.label("cidr");
        let subnet = part
            .subnets
            .entry(
                point
                    .label("subnet_name")
                    .or(cidr)
                    .unwrap_or("default")
                    .to_string(),
            )
            .or_default();
        if point.reading.metric == "openstack_neutron_network_ip_availabilities_total" {
            subnet.total = Some(point.value());
        } else {
            subnet.used = Some(point.value());
        }
        if let Some(cidr) = cidr {
            subnet.cidr = Some(cidr.to_string());
        }
        if let Some(ip_version) = point.label("ip_version") {
            subnet.ip_version = Some(ip_version.to_string());
        }
    }

    fn fold_subnet(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::SUBNET, "id", Some("tenant_id")) else {
            return;
        };
        part.tell_if_said("networkId", point.label("network_id"));
        part.tell_if_said("cidr", point.label("cidr"));
        part.tell_if_said("gatewayIp", point.label("gateway_ip"));
        part.tell_flag("enableDhcp", point.label("enable_dhcp"));
    }

    fn fold_router(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::ROUTER, "id", Some("project_id")) else {
            return;
        };
        part.set_status(point.label("status"), point.at());
        part.router_seen_at = Some(point.at());
        if let Some(admin_up) = point.label("admin_state_up") {
            part.admin_state = Some(if admin_up == "true" { "up" } else { "down" }.to_string());
        }
        part.tell_text("externalNetworkId", point.label("external_network_id"));
    }

    /// `foldL3AgentOfRouter`: one agent that carries a router.
    fn fold_agent_of_router(&mut self, point: &Point<'_, '_>) {
        let (Some(router_id), Some(agent_id)) =
            (point.label("router_id"), point.label("l3_agent_id"))
        else {
            return;
        };
        let part = self.part(kind::ROUTER, router_id, point.at());
        keep(&mut part.region_name, point.region);
        let agents = part
            .facts
            .entry("l3Agents")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(agents) = agents {
            agents.insert(
                agent_id.to_string(),
                serde_json::json!({
                    "host": point.label("agent_host"),
                    "isAlive": point.label("agent_alive") == Some("true"),
                    "isAdminUp": point.label("agent_admin_up") == Some("true"),
                    "haState": point.label("ha_state"),
                }),
            );
        }
        let at = point.at().timestamp_millis();
        let reported_to = at - at.rem_euclid(ROUTER_AGENTS_REPORTED_TO_MS);
        if let Some(reported_to) = DateTime::<Utc>::from_timestamp_millis(reported_to) {
            part.tell("l3AgentsReportedAt", iso(reported_to));
        }
    }

    fn fold_floating_ip(&mut self, point: &Point<'_, '_>) {
        let Some(id) = point.label("id") else {
            return;
        };
        let part = self.part(kind::FLOATING_IP, id, point.at());
        keep(&mut part.name, point.label("floating_ip_address"));
        keep(&mut part.region_name, point.region);
        keep(&mut part.openstack_project_id, point.label("project_id"));
        part.set_status(point.label("status"), point.at());
        part.tell_text("routerId", point.label("router_id"));
        part.tell_if_said("floatingNetworkId", point.label("floating_network_id"));
    }

    fn fold_stack(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::STACK, "id", Some("project_id")) else {
            return;
        };
        part.set_status(point.label("status"), point.at());
        part.tell_text("statusReason", point.label("status_reason"));
        part.tell_text("parentStackId", point.label("parent_id"));
        let was_read = point.label("resources_read") == Some("true");
        for (ids, count, ids_label, count_label) in [
            (
                "ownedInstanceIds",
                "ownedInstanceCount",
                "owned_instance_ids",
                "owned_instance_count",
            ),
            (
                "ownedVolumeIds",
                "ownedVolumeCount",
                "owned_volume_ids",
                "owned_volume_count",
            ),
        ] {
            part.tell(
                ids,
                if was_read {
                    id_list(point.label(ids_label))
                } else {
                    Value::Null
                },
            );
            part.tell_number(count, point.number(count_label).filter(|_| was_read));
        }
    }

    fn fold_container_cluster(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::CONTAINER_CLUSTER, "uuid", Some("project_id"))
        else {
            return;
        };
        part.set_status(point.label("status"), point.at());
        part.tell_if_said("stackId", point.label("stack_id"));
        part.tell_number("nodeCount", point.number("node_count"));
        part.tell_number("masterCount", point.number("master_count"));
        for (fact, label) in [
            ("statusReason", "status_reason"),
            ("healthStatus", "health_status"),
            ("clusterTemplateId", "cluster_template_id"),
            ("clusterTemplateName", "cluster_template_name"),
            ("coeVersion", "coe_version"),
            ("apiAddress", "api_address"),
        ] {
            part.tell_text(fact, point.label(label));
        }
    }

    fn fold_project(&mut self, point: &Point<'_, '_>) {
        if point.label("is_domain") == Some("true") {
            return;
        }
        let Some(id) = point.label("id") else {
            return;
        };
        let part = self.project(point, id);
        keep(&mut part.name, point.label("name"));
        part.set_status(enabled_status(point), point.at());
        for (fact, label) in [
            ("domainId", "domain_id"),
            ("parentId", "parent_id"),
            ("description", "description"),
            ("tags", "tags"),
        ] {
            part.tell_if_said(fact, point.label(label));
        }
    }

    /// A project's row: Keystone's, whatever region its reading is of.
    fn project(&mut self, point: &Point<'_, '_>, id: &str) -> &mut Part {
        let part = self.part(kind::PROJECT, id, point.at());
        keep(&mut part.openstack_project_id, Some(id));
        part
    }

    fn fold_quota(&mut self, point: &Point<'_, '_>, resource: &str, side: QuotaSide) {
        let Some(id) = point.label("tenant_id") else {
            return;
        };
        if side == QuotaSide::Used && point.value() < 0.0 {
            return;
        }
        let part = self.project(point, id);
        keep(&mut part.name, point.label("tenant"));
        let quota = part
            .quota
            .entry(quota_fact_key(resource, point.region))
            .or_default();
        match side {
            QuotaSide::Used => quota.used = Some(point.value()),
            QuotaSide::Limit => quota.limit = Some(point.value()),
        }
    }

    /// `foldRated`: what CloudKitty rated a project's use at, over one period. One that several
    /// regions share names them (`regions`), and is kept for the region it was read for alone:
    /// what an earlier reading kept for another of them goes away, so that it counts once.
    fn fold_rated(&mut self, point: &Point<'_, '_>) {
        let (Some(id), Some(period)) = (point.label("project_id"), point.label("period")) else {
            return;
        };
        if point.value() <= 0.0 {
            return;
        }
        let part = self.project(point, id);
        let region = point.region.unwrap_or("");
        let sharing = point.label("regions").unwrap_or("").split(',');
        for other in sharing.map(crate::pipelines::trim_js) {
            if !other.is_empty() && other != region {
                part.facts.insert(format!("rated:{other}"), Value::Null);
            }
        }
        let rated = part
            .facts
            .entry(format!("rated:{region}"))
            .or_insert(Value::Null);
        if rated.is_null() {
            *rated = Value::Object(Map::new());
        }
        if let Value::Object(rated) = rated {
            rated.insert(
                period.to_string(),
                serde_json::json!({
                    "total": js_number_value(point.value()),
                    "readAt": iso(point.at()),
                }),
            );
        }
    }

    fn fold_domain(&mut self, point: &Point<'_, '_>) {
        let Some(id) = point.label("id") else {
            return;
        };
        let part = self.part(kind::DOMAIN, id, point.at());
        keep(&mut part.name, point.label("name"));
        part.set_status(enabled_status(point), point.at());
    }

    fn fold_share(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::SHARE, "id", Some("project_id")) else {
            return;
        };
        keep(
            &mut part.availability_zone,
            point.label("availability_zone"),
        );
        part.set_status(point.label("status"), point.at());
        if point.reading.metric == "openstack_sharev2_share_gb" {
            part.disk_capacity_bytes = Some(point.value() * BYTES_PER_GIB);
        }
        part.tell_if_said("shareProtocol", point.label("share_proto"));
        part.tell_if_said(
            "shareType",
            point
                .label("share_type_name")
                .or_else(|| point.label("share_type")),
        );
        part.tell_text("accessRulesStatus", point.label("access_rules_status"));
        part.tell_text("backendHost", point.label("host"));
    }

    fn fold_load_balancer(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::LOAD_BALANCER, "id", Some("project_id")) else {
            return;
        };
        part.set_status(point.label("provisioning_status"), point.at());
        part.tell_if_said("operatingStatus", point.label("operating_status"));
        part.tell_if_said("provider", point.label("provider"));
        part.tell_if_said("vipAddress", point.label("vip_address"));
    }

    fn fold_load_balancer_pool(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::LOAD_BALANCER_POOL, "id", Some("project_id"))
        else {
            return;
        };
        part.set_status(point.label("provisioning_status"), point.at());
        part.tell_if_said("operatingStatus", point.label("operating_status"));
        part.tell_if_said("protocol", point.label("protocol"));
        part.tell_if_said("algorithm", point.label("lb_algorithm"));
        let load_balancers: Vec<&str> = point
            .label("loadbalancers")
            .unwrap_or("")
            .split(',')
            .map(crate::pipelines::trim_js)
            .filter(|id| !id.is_empty())
            .collect();
        part.tell("loadBalancerIds", Value::from(load_balancers));
    }

    fn fold_amphora(&mut self, point: &Point<'_, '_>) {
        let Some(id) = point.label("id") else {
            return;
        };
        let part = self.part(kind::AMPHORA, id, point.at());
        keep(&mut part.region_name, point.region);
        part.set_status(point.label("status"), point.at());
        part.tell_if_said("role", point.label("role"));
        part.tell_if_said("computeId", point.label("compute_id"));
        part.tell_text("loadBalancerId", point.label("loadbalancer_id"));
        part.tell_if_said("certExpiresAt", point.label("cert_expiration"));
        part.tell_if_said("haIp", point.label("ha_ip"));
        part.tell_if_said("managementIp", point.label("lb_network_ip"));
    }

    fn fold_listener(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::LISTENER, "id", Some("project_id")) else {
            return;
        };
        part.set_status(point.label("provisioning_status"), point.at());
        part.tell_if_said("operatingStatus", point.label("operating_status"));
        part.tell_if_said("protocol", point.label("protocol"));
        tell_port(part, point);
        part.tell_if_said("loadBalancerId", point.label("loadbalancer_id"));
        part.tell_if_said("defaultPoolId", point.label("default_pool_id"));
    }

    fn fold_member(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::LOAD_BALANCER_MEMBER, "id", Some("project_id"))
        else {
            return;
        };
        part.set_status(point.label("provisioning_status"), point.at());
        part.tell_if_said("operatingStatus", point.label("operating_status"));
        part.tell_if_said("poolId", point.label("pool_id"));
        part.tell_if_said("address", point.label("address"));
        tell_port(part, point);
        part.tell(
            "weight",
            js_number_value(js_number(point.label("weight").unwrap_or(""))),
        );
        part.tell_flag("isBackup", point.label("backup"));
    }

    fn fold_dns_zone(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::DNS_ZONE, "id", Some("tenant_id")) else {
            return;
        };
        part.set_status(point.label("status"), point.at());
        part.tell_if_said("zoneType", point.label("type"));
        part.tell_text("action", point.label("action"));
    }

    fn fold_dns_zone_recordsets(&mut self, point: &Point<'_, '_>) {
        let Some(id) = point.label("zone_id") else {
            return;
        };
        let part = self.part(kind::DNS_ZONE, id, point.at());
        keep(&mut part.name, point.label("zone_name"));
        keep(&mut part.region_name, point.region);
        keep(&mut part.openstack_project_id, point.label("tenant_id"));
        part.tell("recordsetCount", js_number_value(point.value()));
    }

    /// `foldDnsRecordset`: only the record sets that are not served as asked are listed.
    fn fold_dns_recordset(&mut self, point: &Point<'_, '_>) {
        let Some(status) = point
            .label("status")
            .filter(|status| *status != DNS_STATUS_ACTIVE)
        else {
            return;
        };
        let Some(part) = self.part_of(point, kind::DNS_RECORDSET, "id", None) else {
            return;
        };
        part.set_status(Some(status), point.at());
        part.tell_if_said("recordType", point.label("type"));
        part.tell_if_said("zoneId", point.label("zone_id"));
        part.tell_if_said("zoneName", point.label("zone_name"));
    }

    fn fold_object_container(&mut self, point: &Point<'_, '_>) {
        let Some(name) = point.label("container_name") else {
            return;
        };
        let project = point.label("tenant_id");
        let id = match project {
            Some(project) => format!("{project}/{name}"),
            None => name.to_string(),
        };
        let part = self.part(
            kind::OBJECT_CONTAINER,
            &regional(point.region, &id),
            point.at(),
        );
        keep(&mut part.name, Some(name));
        keep(&mut part.region_name, point.region);
        keep(&mut part.openstack_project_id, project);
        if point.reading.metric == "openstack_object_store_bytes" {
            part.disk_allocated_bytes = Some(point.value());
        } else {
            part.tell("objectCount", js_number_value(point.value()));
        }
    }

    fn fold_database_instance(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.part_of(point, kind::DATABASE_INSTANCE, "id", Some("tenant_id"))
        else {
            return;
        };
        part.set_status(point.label("status"), point.at());
        match point.reading.metric {
            "openstack_trove_instance_volume_size_gb" => {
                part.disk_capacity_bytes = Some(point.value() * BYTES_PER_GIB);
            }
            "openstack_trove_instance_volume_used_gb" => {
                part.disk_allocated_bytes = Some(point.value() * BYTES_PER_GIB);
            }
            _ => {
                part.tell_text("faultMessage", point.label("fault_message"));
                part.tell_text("taskDescription", point.label("task_description"));
            }
        }
        part.tell_if_said("datastoreType", point.label("datastore_type"));
        part.tell_if_said("datastoreVersion", point.label("datastore_version"));
        part.tell_text("healthStatus", point.label("health_status"));
    }

    /// `bareMetalNodeEntry`.
    fn bare_metal_node(&mut self, point: &Point<'_, '_>) -> Option<&mut Part> {
        let part = self.part_of(point, kind::BARE_METAL_NODE, "id", Some("owner"))?;
        part.set_status(point.label("provision_state"), point.at());
        Some(part)
    }

    fn fold_bare_metal_node(&mut self, point: &Point<'_, '_>) {
        let Some(part) = self.bare_metal_node(point) else {
            return;
        };
        part.admin_state = Some(
            if point.label("maintenance") == Some("true") {
                BARE_METAL_IN_MAINTENANCE
            } else {
                BARE_METAL_IN_SERVICE
            }
            .to_string(),
        );
        part.disabled_reason = point.label("maintenance_reason").map(str::to_string);
        part.tell_text("powerState", point.label("power_state"));
        part.tell_text("resourceClass", point.label("resource_class"));
        part.tell(
            "isRetired",
            Value::Bool(point.label("retired") == Some("true")),
        );
        part.tell_text("retiredReason", point.label("retired_reason"));
        // Only a probe that reads the cloud itself says a node's driver, and it says the
        // rest of these every time.
        let Some(driver) = point.label("driver") else {
            return;
        };
        part.tell("driver", Value::from(driver));
        for (fact, label) in [
            ("instanceId", "instance_uuid"),
            ("fault", "fault"),
            ("targetProvisionState", "target_provision_state"),
            ("targetPowerState", "target_power_state"),
            ("lessee", "lessee"),
            ("conductor", "conductor"),
            ("conductorGroup", "conductor_group"),
        ] {
            part.tell_text(fact, point.label(label));
        }
        if let Some(last_error) = point.label("last_error") {
            part.tell("lastError", Value::from(last_error));
            part.tell("lastErrorReadAt", iso(point.at()));
        } else if !is_bare_metal_error(part.status.as_deref()) {
            part.tell("lastError", Value::Null);
            part.tell("lastErrorReadAt", Value::Null);
        }
    }

    fn fold_bare_metal_time(&mut self, point: &Point<'_, '_>, fact: &str) {
        let Some(part) = self.bare_metal_node(point) else {
            return;
        };
        if point.value() <= 0.0 {
            return;
        }
        // In range: a time past what a date holds is none.
        #[allow(clippy::cast_possible_truncation)]
        let millis = (point.value() * 1000.0) as i64;
        if let Some(at) = DateTime::<Utc>::from_timestamp_millis(millis) {
            part.tell(fact, iso(at));
        }
    }
}

/// `setPlacementReading`.
fn read_placement(part: &mut Part, metric: &str, resource: &str, value: f64) {
    let reading: &mut PlacementReading = part.placement.entry(resource.to_string()).or_default();
    match metric {
        "openstack_placement_resource_total" => reading.total = Some(value),
        "openstack_placement_resource_reserved" => reading.reserved = Some(value),
        "openstack_placement_resource_allocation_ratio" => reading.ratio = Some(value),
        _ => reading.usage = Some(value),
    }
}

/// `protocolPort`: the port as a number; nothing for none.
fn tell_port(part: &mut Part, point: &Point<'_, '_>) {
    let port = js_number(point.label("protocol_port").unwrap_or(""));
    if port.is_finite() && port != 0.0 {
        part.tell("protocolPort", js_number_value(port));
    }
}

/// Whether a project or a domain is enabled, as its status.
fn enabled_status<'a>(point: &Point<'_, 'a>) -> Option<&'a str> {
    point.label("enabled").map(|enabled| {
        if enabled == "true" {
            "enabled"
        } else {
            "disabled"
        }
    })
}
