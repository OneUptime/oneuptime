use super::*;
use crate::openstack::access_check::{
    classify_access_failure, classify_access_list, get_openstack_access_level,
    get_plain_http_message, OpenStackRefusedEndpoint,
};
use crate::openstack::checks::{
    bound_fault_message, get_openstack_check_token_refusal, get_openstack_janitor_age_in_ms,
    get_openstack_lifecycle_run_budget_in_ms, is_openstack_role_refused,
    judge_openstack_api_answer, ping_openstack_address, plan_openstack_api_check_reads,
    run_openstack_api_check, run_openstack_lifecycle_check, CheckResourceKind, OpenStackCheckDeps,
    OpenStackOwnedResource,
};
use crate::openstack::client::{
    build_openstack_query_string, encode_uri_component, get_openstack_rolling_turns,
    get_openstack_slow_service_every_minutes, gets_to_vouch_for_rows, is_openstack_summary_mode,
    is_series_kept_in_summary_mode, share_of_cycle, start_openstack_rolling_cycle,
    stop_openstack_rolling_cycle, take_read_turn, OpenStackClock, OpenStackGetOptions,
    OpenStackListOptions, OpenStackPaging, OpenStackQueryValue, OpenStackReadSpec,
    OpenStackReadState, OpenStackReadTurns, OpenStackRollingSend, OpenStackRollingState,
    OpenStackSendGate, OpenStackServiceClient, OpenStackServiceClientOptions, OpenStackServiceRun,
};
use crate::openstack::collectors::{
    choose_compute_microversion, compare_microversions, compute_microversion_headers,
    to_swift_account_url,
};
use crate::openstack::keystone::{
    catalog_types_for, compute_retry_delay_in_ms, diagnose_password_scope, find_openstack_endpoint,
    get_openstack_catalog_regions, get_openstack_compute_root_url, keystone_login,
    revoke_keystone_token, service_of_catalog_type, to_openstack_service_base_url,
    OpenStackBackoffMemory, OpenStackCatalogEndpoint, OpenStackCatalogService,
    OpenStackCollectorMemory, OpenStackKeystoneSession, OpenStackToken,
};
use crate::openstack::otlp::stable_cinder_service_uuid;
use crate::openstack::transport::{
    classify_openstack_error, format_cert_rejection, is_swift_recon_request, read_error_message,
    resolve_openstack_url, LiveOpenStackTransport, OpenStackApiErrorKind, OpenStackHttpRequest,
    OpenStackHttpResponse, OpenStackTransport, OpenStackTransportError,
};
use crate::openstack::types::{
    add_cloudkitty_rows, build_openstack_check_name, build_openstack_check_run_id,
    get_catalog_url_refusal, get_cloudkitty_periods, get_openstack_candidates_query,
    get_openstack_capacity_host_state, get_openstack_check_key, get_openstack_check_stamp,
    get_openstack_flavor_request, get_openstack_metrics_size_in_bytes,
    get_openstack_short_host_name, get_openstack_trace_headers, is_forbidden_host_literal,
    is_openstack_check_key, is_openstack_rbd_protocol, normalize_openstack_auth_url,
    parse_openstack_check_name, parse_openstack_rbd_location, read_cloudkitty_report,
    read_cloudkitty_summary, read_openstack_allocation_candidates, read_openstack_trace_id,
    split_openstack_collection_report, to_openstack_resources_query, OpenStackApiCheckJob,
    OpenStackCollectionErrorCode, OpenStackCollectionJob, OpenStackCollectionOptions,
    OpenStackConnectionTestJob, OpenStackCredential, OpenStackLifecycleCheckJob,
    OpenStackLifecycleCheckOptions, OpenStackMetric, OpenStackPresentedCertificate,
    OpenStackServiceOutcome, OpenStackServiceType, SERVICES_IN_ORDER,
};
use crate::pinned_tls::{self, sha256_fingerprint_der, PinPolicy};
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use ou_openstack::instance_metrics::InstanceMetricsMode;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Evaluates whether a peer certificate is acceptable under OpenStack's multi-fingerprint rule
/// (`judgeOpenStackCertificate` in `OpenStackTls.ts`).
fn judge_openstack_certificate(
    der: &[u8],
    authorized: bool,
    authorization_error: Option<&str>,
    trusted_fingerprints: &[String],
    host: &str,
    port: u16,
) -> Result<(), OpenStackTransportError> {
    let pin_policy = PinPolicy::from_list(trusted_fingerprints.to_vec());
    pinned_tls::judge_peer_certificate(der, authorized, authorization_error, &pin_policy, None)
        .map_err(|rejection| format_cert_rejection(host, port, rejection))
}

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug)]
struct FakeClock {
    now: AtomicI64,
}

impl FakeClock {
    fn new(start_ms: i64) -> Arc<Self> {
        Arc::new(Self {
            now: AtomicI64::new(start_ms),
        })
    }

    fn advance(&self, delta_ms: i64) {
        self.now.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

#[async_trait]
impl OpenStackClock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    async fn sleep(&self, milliseconds: u64) {
        self.now.fetch_add(milliseconds as i64, Ordering::SeqCst);
    }

    fn random(&self) -> f64 {
        0.5
    }
}

fn json_http(status: u16, body: Value) -> OpenStackHttpResponse {
    let mut headers = BTreeMap::new();
    headers.insert(
        "content-type".to_string(),
        vec!["application/json".to_string()],
    );
    headers.insert(
        "date".to_string(),
        vec!["Mon, 01 Jan 2026 00:00:00 GMT".to_string()],
    );
    OpenStackHttpResponse {
        status,
        headers,
        body: body.to_string(),
    }
}

fn full_catalog_json(plain_http_rating: bool) -> Value {
    let rating_url = if plain_http_rating {
        "http://cloudkitty.cloud.test:8889"
    } else {
        "https://cloudkitty.cloud.test:8889"
    };
    let eps = |url: &str| json!([{ "interface": "public", "region_id": "RegionOne", "url": url }]);
    json!([
        { "type": "identity", "name": "keystone", "endpoints": eps("https://keystone.cloud.test:5000/v3") },
        { "type": "compute", "name": "nova", "endpoints": eps("https://nova.cloud.test:8774/v2.1") },
        { "type": "placement", "name": "placement", "endpoints": eps("https://placement.cloud.test:8778") },
        { "type": "network", "name": "neutron", "endpoints": eps("https://neutron.cloud.test:9696") },
        { "type": "volumev3", "name": "cinder", "endpoints": eps("https://cinder.cloud.test:8776/v3/proj-1") },
        { "type": "image", "name": "glance", "endpoints": eps("https://glance.cloud.test:9292") },
        { "type": "baremetal", "name": "ironic", "endpoints": eps("https://ironic.cloud.test:6385") },
        { "type": "orchestration", "name": "heat", "endpoints": eps("https://heat.cloud.test:8004/v1/proj-1") },
        { "type": "container-infra", "name": "magnum", "endpoints": eps("https://magnum.cloud.test:9511/v1") },
        { "type": "sharev2", "name": "manila", "endpoints": eps("https://manila.cloud.test:8786/v2/proj-1") },
        { "type": "load-balancer", "name": "octavia", "endpoints": eps("https://octavia.cloud.test:9876") },
        { "type": "database", "name": "trove", "endpoints": eps("https://trove.cloud.test:8779/v1.0/proj-1") },
        { "type": "metric", "name": "gnocchi", "endpoints": eps("https://gnocchi.cloud.test:8041") },
        { "type": "dns", "name": "designate", "endpoints": eps("https://designate.cloud.test:9001") },
        { "type": "object-store", "name": "swift", "endpoints": eps("https://swift.cloud.test:8080/v1/AUTH_proj-1") },
        { "type": "key-manager", "name": "barbican", "endpoints": eps("https://barbican.cloud.test:9311") },
        { "type": "rating", "name": "cloudkitty", "endpoints": eps(rating_url) }
    ])
}

// ---------------------------------------------------------------------------
// 1. Full 17-service Mock Cloud: collect_openstack + OTLP + Rolling + Test
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct FullOpenStackCloud {
    run_counter: AtomicUsize,
    cloudkitty_v1_fallback: AtomicBool,
    plain_http_rating: AtomicBool,
    keystone_401: AtomicBool,
    unscoped_ok: AtomicBool,
    empty_catalog: AtomicBool,
    refuse_all_services: AtomicBool,
    stats_tick: AtomicUsize,
}

impl FullOpenStackCloud {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            run_counter: AtomicUsize::new(1),
            cloudkitty_v1_fallback: AtomicBool::new(false),
            plain_http_rating: AtomicBool::new(false),
            keystone_401: AtomicBool::new(false),
            unscoped_ok: AtomicBool::new(false),
            empty_catalog: AtomicBool::new(false),
            refuse_all_services: AtomicBool::new(false),
            stats_tick: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl OpenStackTransport for FullOpenStackCloud {
    async fn send(
        &self,
        req: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let u = req.url.as_str();

        // Keystone auth & token revoke
        if u.ends_with("/v3/auth/tokens") {
            if req.method == "DELETE" {
                return Ok(json_http(204, json!({})));
            }
            if self.keystone_401.load(Ordering::SeqCst) {
                let is_unscoped = req
                    .body
                    .as_deref()
                    .is_some_and(|b| b.contains("\"password\"") && !b.contains("\"scope\""));
                if is_unscoped && self.unscoped_ok.load(Ordering::SeqCst) {
                    let mut resp = json_http(201, json!({"token": {"roles": []}}));
                    resp.headers.insert(
                        "x-subject-token".to_string(),
                        vec!["unscoped-tok".to_string()],
                    );
                    return Ok(resp);
                }
                return Ok(json_http(
                    401,
                    json!({"error": {"message": "The request you have made requires authentication."}}),
                ));
            }
            let catalog = if self.empty_catalog.load(Ordering::SeqCst) {
                json!([])
            } else {
                full_catalog_json(self.plain_http_rating.load(Ordering::SeqCst))
            };
            let mut resp = json_http(
                201,
                json!({
                    "token": {
                        "expires_at": "2030-01-01T00:00:00.000000Z",
                        "project": { "id": "proj-1", "name": "monitoring" },
                        "roles": [{ "name": "admin" }, { "name": "ResellerAdmin" }],
                        "is_admin_project": false,
                        "application_credential": { "restricted": true, "access_rules": [{"id": "r1"}] },
                        "catalog": catalog
                    }
                }),
            );
            resp.headers.insert(
                "x-subject-token".to_string(),
                vec!["tok-full-1".to_string()],
            );
            return Ok(resp);
        }

        if self.refuse_all_services.load(Ordering::SeqCst) {
            return Ok(json_http(403, json!({"error": {"message": "forbidden"}})));
        }

        // Swift /recon plain HTTP
        if u.contains("/recon/ringmd5") {
            return Ok(json_http(
                200,
                json!({"/etc/swift/account.ring.gz": "aaa", "/etc/swift/object.ring.gz": "bbb"}),
            ));
        }
        if u.contains("/recon/replication/") {
            return Ok(json_http(
                200,
                json!({"replication_last": 1_700_000_000.0, "replication_time": 12.5}),
            ));
        }
        if u.contains("/recon/unmounted") {
            return Ok(json_http(200, json!([{"device": "sdb1"}])));
        }

        // Identity (Keystone)
        if u.contains("keystone.cloud.test") {
            if u.contains("/domains") {
                return Ok(json_http(
                    200,
                    json!({
                        "truncated": true,
                        "domains": [{"id": "default", "name": "Default", "description": "Default domain", "enabled": true}]
                    }),
                ));
            }
            if u.contains("/projects") {
                return Ok(json_http(
                    200,
                    json!({
                        "truncated": true,
                        "projects": [
                            {"id": "proj-1", "name": "monitoring", "domain_id": "default", "enabled": true, "is_domain": false, "tags": ["ops"]},
                            {"id": "proj-2", "name": "tenant-b", "domain_id": "default", "enabled": true, "is_domain": false, "tags": []}
                        ]
                    }),
                ));
            }
            if u.contains("/regions") {
                return Ok(json_http(200, json!({"regions": [{"id": "RegionOne"}]})));
            }
            if u.contains("/users") {
                return Ok(json_http(
                    200,
                    json!({"users": [{"id": "u1"}, {"id": "u2"}]}),
                ));
            }
            if u.contains("/groups") {
                return Ok(json_http(200, json!({"groups": [{"id": "g1"}]})));
            }
        }

        // Compute (Nova)
        if u.contains("nova.cloud.test") {
            if u == "https://nova.cloud.test:8774/" {
                return Ok(json_http(
                    300,
                    json!({"versions": [{"id": "v2.1", "version": "2.90", "min_version": "2.1"}]}),
                ));
            }
            if u.contains("/os-services") {
                return Ok(json_http(
                    200,
                    json!({"services": [
                        {"id": "s1", "binary": "nova-compute", "host": "cmp-01.lab", "zone": "nova", "status": "enabled", "state": "up", "forced_down": false},
                        {"id": "s2", "binary": "nova-compute", "host": "cmp-02.lab", "zone": "nova", "status": "disabled", "state": "down", "disabled_reason": "maint", "forced_down": true}
                    ]}),
                ));
            }
            if u.contains("/os-hypervisors/detail") {
                return Ok(json_http(
                    200,
                    json!({"hypervisors": [{
                        "hypervisor_hostname": "cmp-01.lab",
                        "service": {"host": "cmp-01.lab"},
                        "running_vms": 2,
                        "current_workload": 0,
                        "cpu_info": "{\"topology\":{\"cells\":1,\"sockets\":2,\"cores\":8,\"threads\":2}}",
                        "vcpus_used": 4,
                        "memory_mb": 65536,
                        "memory_mb_used": 8192,
                        "local_gb": 500,
                        "local_gb_used": 100,
                        "free_disk_gb": 400
                    }]}),
                ));
            }
            if u.contains("/os-aggregates") {
                return Ok(json_http(
                    200,
                    json!({"aggregates": [
                        {"name": "az-only", "availability_zone": "nova", "hosts": ["cmp-01.lab"], "metadata": {"availability_zone": "nova"}},
                        {"name": "gpu-pool", "availability_zone": "nova", "hosts": ["cmp-01.lab"], "metadata": {"gpu": "true"}}
                    ]}),
                ));
            }
            if u.contains("/os-availability-zone") {
                return Ok(json_http(
                    200,
                    json!({"availabilityZoneInfo": [{"zoneName": "nova"}]}),
                ));
            }
            if u.contains("/flavors/detail") {
                return Ok(json_http(
                    200,
                    json!({"flavors": [
                        {
                            "id": "flv-1", "name": "m1.small", "vcpus": 2, "ram": 2048, "disk": 20,
                            "OS-FLV-EXT-DATA:ephemeral": 0, "swap": 512,
                            "os-flavor-access:is_public": true, "OS-FLV-DISABLED:disabled": false,
                            "extra_specs": {
                                "hw:cpu_policy": "dedicated",
                                "hw:emulator_threads_policy": "isolate",
                                "hw:cpu_thread_policy": "require",
                                "resources:CUSTOM_GPU": "1",
                                "trait:HW_CPU_X86_AVX2": "required",
                                "trait:CUSTOM_BAD": "forbidden"
                            }
                        },
                        {
                            "id": "flv-dis", "name": "m1.disabled", "vcpus": 1, "ram": 512, "disk": 1,
                            "os-flavor-access:is_public": false, "OS-FLV-DISABLED:disabled": true,
                            "extra_specs": {"hw:cpu_thread_policy": "isolate"}
                        }
                    ]}),
                ));
            }
            if u.contains("/os-instance-actions") {
                return Ok(json_http(
                    200,
                    json!({"instanceActions": [{
                        "action": "create",
                        "request_id": "req-1",
                        "start_time": "2026-01-01T00:00:00.000000",
                        "message": "Error",
                        "user_id": "u1",
                        "project_id": "proj-1",
                        "updated_at": "2026-01-01T00:00:05.000000"
                    }]}),
                ));
            }
            if u.contains("/servers/detail") || u.contains("/servers?") || u.ends_with("/servers") {
                return Ok(json_http(
                    200,
                    json!({"servers": [
                        {
                            "id": "srv-1", "name": "web-01", "status": "ACTIVE",
                            "tenant_id": "proj-1", "user_id": "u1",
                            "addresses": {"private": [{"addr": "10.0.0.10", "version": 4, "OS-EXT-IPS:type": "fixed"}, {"addr": "198.51.100.5", "version": 4, "OS-EXT-IPS:type": "floating"}, {"addr": "fd00::1", "version": 6}]},
                            "hostId": "h1", "OS-EXT-SRV-ATTR:hypervisor_hostname": "cmp-01.lab",
                            "OS-EXT-AZ:availability_zone": "nova",
                            "flavor": {"original_name": "m1.small"},
                            "OS-EXT-SRV-ATTR:instance_name": "instance-0001",
                            "image": {"id": "img-1"}, "updated": "2026-01-01T00:00:10Z"
                        },
                        {
                            "id": "srv-2", "name": "broken-01", "status": "ERROR",
                            "tenant_id": "proj-2", "user_id": "u2",
                            "flavor": {"id": "flv-1"}, "updated": "2026-01-01T00:00:11Z",
                            "fault": {"code": 500, "message": "No valid host was found"}
                        }
                    ]}),
                ));
            }
            if u.contains("/os-quota-sets/") {
                return Ok(json_http(
                    200,
                    json!({"quota_set": {"cores": {"in_use": 4, "reserved": 0, "limit": 20}, "ram": {"in_use": 4096, "reserved": 0, "limit": 51200}}}),
                ));
            }
            if u.contains("/limits") {
                return Ok(json_http(
                    200,
                    json!({"limits": {"absolute": {"maxTotalCores": 20, "totalCoresUsed": 4, "maxTotalRAMSize": 51200, "totalRAMUsed": 4096, "maxTotalInstances": 10, "totalInstancesUsed": 2}}}),
                ));
            }
        }

        // Placement
        if u.contains("placement.cloud.test") {
            let gen_val = self.run_counter.load(Ordering::SeqCst) as f64;
            if u.contains("/allocation_candidates") {
                return Ok(json_http(
                    200,
                    json!({
                        "allocation_requests": [{
                            "allocations": {
                                "rp-1": { "resources": { "PCPU": 3, "MEMORY_MB": 2048, "DISK_GB": 21, "CUSTOM_GPU": 1 } }
                            }
                        }],
                        "provider_summaries": {
                            "rp-1": {
                                "root_provider_uuid": "rp-1",
                                "resources": {
                                    "PCPU": {"capacity": 32, "used": 4},
                                    "MEMORY_MB": {"capacity": 65536, "used": 8192},
                                    "DISK_GB": {"capacity": 500, "used": 100},
                                    "CUSTOM_GPU": {"capacity": 4, "used": 0}
                                }
                            }
                        }
                    }),
                ));
            }
            if u.ends_with("/inventories") {
                return Ok(json_http(
                    200,
                    json!({
                        "resource_provider_generation": gen_val,
                        "inventories": {"VCPU": {"total": 32, "reserved": 2, "allocation_ratio": 4.0}}
                    }),
                ));
            }
            if u.ends_with("/usages") {
                return Ok(json_http(200, json!({"usages": {"VCPU": 8}})));
            }
            if u.ends_with("/allocations") {
                return Ok(json_http(
                    200,
                    json!({"allocations": {"srv-1": {"resources": {"VCPU": 2}}}}),
                ));
            }
            if u.contains("/resource_providers") {
                return Ok(json_http(
                    200,
                    json!({"resource_providers": [
                        {"uuid": "rp-1", "name": "cmp-01.lab", "generation": gen_val},
                        {"uuid": "rp-2", "name": "cmp-02.lab", "generation": 1}
                    ]}),
                ));
            }
        }

        // Network (Neutron)
        if u.contains("neutron.cloud.test") {
            if u.contains("/l3-agents") {
                return Ok(json_http(
                    200,
                    json!({"agents": [{"id": "ag-l3", "host": "net-01", "ha_state": "active", "alive": true, "admin_state_up": true}]}),
                ));
            }
            if u.contains("/dhcp-networks") {
                return Ok(json_http(200, json!({"networks": [{"id": "net-1"}]})));
            }
            if u.contains("/agents") {
                return Ok(json_http(
                    200,
                    json!({"agents": [
                        {"id": "ag-l3", "binary": "neutron-l3-agent", "host": "net-01", "availability_zone": "nova", "alive": true, "admin_state_up": true},
                        {"id": "ag-dhcp", "binary": "neutron-dhcp-agent", "host": "net-01", "availability_zone": "nova", "alive": true, "admin_state_up": true}
                    ]}),
                ));
            }
            if u.contains("/networks") {
                return Ok(json_http(
                    200,
                    json!({"networks": [
                        {"id": "net-ext", "name": "public", "project_id": "proj-1", "status": "ACTIVE", "shared": true, "router:external": true, "provider:network_type": "flat", "mtu": 1500, "subnets": ["sub-1"], "tags": ["ext"]},
                        {"id": "net-1", "name": "private", "project_id": "proj-2", "status": "DOWN", "shared": false, "router:external": false, "mtu": 1450, "subnets": ["sub-1"], "tags": []}
                    ]}),
                ));
            }
            if u.contains("/subnets") {
                return Ok(json_http(
                    200,
                    json!({"subnets": [{"id": "sub-1", "name": "sub-priv", "project_id": "proj-2", "network_id": "net-1", "cidr": "10.0.0.0/24", "gateway_ip": "10.0.0.1", "enable_dhcp": true, "dns_nameservers": ["1.1.1.1"], "tags": []}]}),
                ));
            }
            if u.contains("/routers") {
                return Ok(json_http(
                    200,
                    json!({"routers": [
                        {"id": "rtr-1", "name": "edge", "project_id": "proj-1", "status": "ACTIVE", "admin_state_up": true, "external_gateway_info": {"network_id": "net-ext"}},
                        {"id": "rtr-2", "name": "broken", "project_id": "proj-2", "status": "ERROR", "admin_state_up": false}
                    ]}),
                ));
            }
            if u.contains("/floatingips") {
                return Ok(json_http(
                    200,
                    json!({"floatingips": [
                        {"id": "fip-1", "floating_ip_address": "198.51.100.5", "floating_network_id": "net-ext", "router_id": "rtr-1", "port_id": "p1", "fixed_ip_address": "10.0.0.10", "status": "DOWN", "project_id": "proj-1"}
                    ]}),
                ));
            }
            if u.contains("/network-ip-availabilities") {
                return Ok(json_http(
                    200,
                    json!({"network_ip_availabilities": [{
                        "network_id": "net-1", "network_name": "private", "project_id": "proj-2",
                        "subnet_ip_availability": [{"subnet_name": "sub-priv", "cidr": "10.0.0.0/24", "ip_version": 4, "total_ips": 253, "used_ips": 12}]
                    }]}),
                ));
            }
            if u.contains("/security-groups") {
                return Ok(json_http(200, json!({"security_groups": [{"id": "sg-1"}]})));
            }
            if u.contains("/extensions") {
                return Ok(json_http(200, json!({"extensions": [{"alias": "vpnaas"}]})));
            }
            if u.contains("/vpn/vpnservices") {
                return Ok(json_http(
                    200,
                    json!({"vpnservices": [{"id": "vpn-1", "name": "corp", "project_id": "proj-1", "subnet_id": "sub-1", "router_id": "rtr-1", "status": "ACTIVE", "admin_state_up": true, "external_v4_ip": "198.51.100.9"}]}),
                ));
            }
            if u.contains("/vpn/ipsec-site-connections") {
                return Ok(json_http(
                    200,
                    json!({"ipsec_site_connections": [{"id": "conn-1", "name": "branch", "project_id": "proj-1", "status": "DOWN", "admin_state_up": true, "vpnservice_id": "vpn-1", "ikepolicy_id": "ike-1", "ipsecpolicy_id": "ipsec-1", "peer_id": "203.0.113.2"}]}),
                ));
            }
            if u.contains("/vpn/endpoint-groups") {
                return Ok(json_http(200, json!({"endpoint_groups": [{"id": "eg1"}]})));
            }
            if u.contains("/vpn/ikepolicies") {
                return Ok(json_http(200, json!({"ikepolicies": [{"id": "ike1"}]})));
            }
            if u.contains("/vpn/ipsecpolicies") {
                return Ok(json_http(200, json!({"ipsecpolicies": [{"id": "ipsec1"}]})));
            }
            if u.contains("/ports") {
                return Ok(json_http(
                    200,
                    json!({"ports": [
                        {"id": "p1", "network_id": "net-1", "mac_address": "fa:16:3e:00:00:01", "device_owner": "compute:nova", "device_id": "srv-1", "status": "ACTIVE", "binding:vif_type": "ovs", "admin_state_up": true, "fixed_ips": []},
                        {"id": "p2", "network_id": "net-1", "mac_address": "fa:16:3e:00:00:02", "device_owner": "neutron:LOADBALANCERV2", "device_id": "lb-1", "status": "DOWN", "admin_state_up": true, "fixed_ips": [{"ip_address": "10.0.0.20"}]}
                    ]}),
                ));
            }
            if u.contains("/quotas/") {
                return Ok(json_http(
                    200,
                    json!({"quota": {"network": {"used": 2, "reserved": 0, "limit": 10}, "router": {"used": 1, "reserved": 0, "limit": 5}}}),
                ));
            }
        }

        // Volume (Cinder)
        if u.contains("cinder.cloud.test") {
            if u.contains("/os-services") {
                return Ok(json_http(
                    200,
                    json!({"services": [{"binary": "cinder-volume", "host": "stor-01@ceph", "zone": "nova", "status": "enabled", "state": "up"}]}),
                ));
            }
            if u.contains("/scheduler-stats/get_pools") {
                return Ok(json_http(
                    200,
                    json!({"pools": [{"name": "stor-01@ceph#rbd", "capabilities": {"total_capacity_gb": 1000, "free_capacity_gb": 600, "allocated_capacity_gb": 400, "provisioned_capacity_gb": 500, "max_over_subscription_ratio": 2.0, "storage_protocol": "ceph", "volume_backend_name": "ceph"}}]}),
                ));
            }
            if u.contains("/volumes") {
                return Ok(json_http(
                    200,
                    json!({"volumes": [
                        {"id": "vol-1", "name": "data-1", "size": 50, "status": "in-use", "volume_type": "ssd", "availability_zone": "nova", "bootable": "true", "os-vol-tenant-attr:tenant_id": "proj-1", "os-vol-host-attr:host": "stor-01@ceph#rbd"},
                        {"id": "vol-2", "name": "bad-vol", "size": 10, "status": "error", "os-vol-tenant-attr:tenant_id": "proj-2"}
                    ]}),
                ));
            }
            if u.contains("/snapshots/detail") {
                return Ok(json_http(
                    200,
                    json!({"snapshots": [{"id": "snap-1", "name": "s1", "volume_id": "vol-1", "size": 50, "status": "available", "os-extended-snapshot-attributes:project_id": "proj-1"}]}),
                ));
            }
            if u.contains("/backups/detail") {
                return Ok(json_http(
                    200,
                    json!({"backups": [{"id": "bkp-1", "name": "b1", "volume_id": "vol-1", "size": 50, "status": "available", "os-backup-project-attr:project_id": "proj-1"}]}),
                ));
            }
            if u.contains("/os-quota-sets/") {
                return Ok(json_http(
                    200,
                    json!({"quota_set": {"gigabytes": {"limit": 1000, "in_use": 60}, "backup_gigabytes": {"limit": 500, "in_use": 50}, "gigabytes_ssd": {"limit": 400, "in_use": 50}}}),
                ));
            }
        }

        // Image (Glance)
        if u.contains("glance.cloud.test") {
            return Ok(json_http(
                200,
                json!({"images": [{
                    "id": "img-1", "name": "ubuntu-24.04", "status": "active", "visibility": "public",
                    "owner": "proj-1", "size": 536870912, "created_at": "2025-12-01T00:00:00Z",
                    "direct_url": "rbd://fsid-1/images/img-1/snap"
                }]}),
            ));
        }

        // BareMetal (Ironic)
        if u.contains("ironic.cloud.test") {
            if u.contains("/v1/conductors") {
                return Ok(json_http(
                    200,
                    json!({"conductors": [{"hostname": "bm-cond-1", "alive": true, "conductor_group": "g1"}]}),
                ));
            }
            return Ok(json_http(
                200,
                json!({"nodes": [{"uuid": "bm-1", "name": "blade-1", "provision_state": "active", "power_state": "power on", "maintenance": false, "resource_class": "baremetal", "driver": "ipmi", "owner": "proj-1"}]}),
            ));
        }

        // Orchestration (Heat)
        if u.contains("heat.cloud.test") {
            if u.contains("/resources") {
                return Ok(json_http(
                    200,
                    json!({"resources": [{"resource_status": "CREATE_COMPLETE"}, {"resource_status": "CREATE_FAILED", "resource_type": "OS::Nova::Server", "resource_name": "web", "resource_status_reason": "timeout"}]}),
                ));
            }
            if u.contains("/services") {
                return Ok(json_http(
                    200,
                    json!({"services": [{"id": "he-1", "hostname": "ctrl-1", "binary": "heat-engine", "status": "up"}]}),
                ));
            }
            return Ok(json_http(
                200,
                json!({"stacks": [{"id": "st-1", "stack_name": "app-stack", "stack_status": "CREATE_FAILED", "project": "proj-1", "stack_status_reason": "Resource failed"}]}),
            ));
        }

        // ContainerInfra (Magnum)
        if u.contains("magnum.cloud.test") {
            if u.contains("/clusters/k8s-1") {
                return Ok(json_http(
                    200,
                    json!({"uuid": "k8s-1", "status": "CREATE_COMPLETE", "project_id": "proj-1", "coe_version": "v1.30.0", "api_address": "https://10.0.1.5:6443"}),
                ));
            }
            if u.contains("/clustertemplates") {
                return Ok(json_http(
                    200,
                    json!({"clustertemplates": [{"uuid": "tpl-1", "name": "k8s-v1.30"}]}),
                ));
            }
            if u.contains("/mservices") {
                return Ok(json_http(
                    200,
                    json!({"mservices": [{"id": 1, "host": "ctrl-1", "binary": "magnum-conductor", "state": "up"}]}),
                ));
            }
            return Ok(json_http(
                200,
                json!({"clusters": [{"uuid": "k8s-1", "name": "prod-k8s", "status": "CREATE_COMPLETE", "health_status": "HEALTHY", "master_count": 3, "node_count": 5, "cluster_template_id": "tpl-1"}]}),
            ));
        }

        // SharedFileSystems (Manila)
        if u.contains("manila.cloud.test") {
            if u.contains("/services") {
                return Ok(json_http(
                    200,
                    json!({"services": [{"id": 1, "host": "manila-1", "binary": "manila-share", "zone": "nova", "status": "enabled", "state": "up"}]}),
                ));
            }
            return Ok(json_http(
                200,
                json!({"shares": [{"id": "sh-1", "name": "nfs-prod", "size": 100, "status": "available", "share_proto": "NFS", "project_id": "proj-1", "availability_zone": "nova"}]}),
            ));
        }

        // LoadBalancer (Octavia)
        if u.contains("octavia.cloud.test") {
            let tick = self.stats_tick.fetch_add(1, Ordering::SeqCst) as f64;
            if u.ends_with("/stats") {
                return Ok(json_http(
                    200,
                    json!({"stats": {
                        "active_connections": 10.0 + tick,
                        "total_connections": 1000.0 + tick * 600.0,
                        "bytes_in": 10000.0 + tick * 6000.0,
                        "bytes_out": 20000.0 + tick * 12000.0,
                        "request_errors": 1.0 + tick
                    }}),
                ));
            }
            if u.contains("/members") {
                return Ok(json_http(
                    200,
                    json!({"members": [{"id": "m-1", "name": "web-m1", "address": "10.0.0.10", "protocol_port": 80, "operating_status": "ONLINE", "provisioning_status": "ACTIVE"}]}),
                ));
            }
            if u.contains("/pools") {
                return Ok(json_http(
                    200,
                    json!({"pools": [{"id": "pool-1", "name": "web-pool", "loadbalancers": [{"id": "lb-1"}], "operating_status": "ONLINE", "provisioning_status": "ACTIVE"}]}),
                ));
            }
            if u.contains("/listeners") {
                return Ok(json_http(
                    200,
                    json!({"listeners": [{"id": "lst-1", "name": "https", "protocol": "HTTPS", "protocol_port": 443, "loadbalancers": [{"id": "lb-1"}], "operating_status": "ONLINE", "provisioning_status": "ACTIVE"}]}),
                ));
            }
            if u.contains("/amphorae") {
                return Ok(json_http(
                    200,
                    json!({"amphorae": [{"id": "amp-1", "loadbalancer_id": "lb-1", "status": "ALLOCATED", "role": "MASTER", "cert_expiration": "2026-06-01T00:00:00Z"}]}),
                ));
            }
            return Ok(json_http(
                200,
                json!({"loadbalancers": [{"id": "lb-1", "name": "edge-lb", "project_id": "proj-1", "operating_status": "ONLINE", "provisioning_status": "ACTIVE", "vip_address": "10.0.0.50"}]}),
            ));
        }

        // Database (Trove)
        if u.contains("trove.cloud.test") {
            return Ok(json_http(
                200,
                json!({"instances": [{"id": "db-1", "name": "pg-prod", "status": "ERROR", "tenant_id": "proj-1", "datastore": {"type": "postgresql", "version": "16"}, "volume": {"size": 50, "used": 25}}]}),
            ));
        }

        // Metric (Gnocchi)
        if u.contains("gnocchi.cloud.test") {
            return Ok(json_http(
                200,
                json!({"storage": {"summary": {"metrics": 100, "measures": 5000}}, "metricd": {"processors": ["p1", "p2"]}}),
            ));
        }

        // DNS (Designate)
        if u.contains("designate.cloud.test") {
            if u.contains("/recordsets") {
                return Ok(json_http(
                    200,
                    json!({"recordsets": [{"id": "rs-1", "zone_id": "z-err", "name": "api.example.com.", "type": "A", "status": "ERROR", "project_id": "proj-1"}]}),
                ));
            }
            if u.contains("/service_statuses") {
                return Ok(json_http(
                    200,
                    json!({"service_statuses": [{"id": "ds-1", "hostname": "dns-1", "service_name": "central", "status": "UP"}]}),
                ));
            }
            return Ok(json_http(
                200,
                json!({"zones": [
                    {"id": "z-ok", "name": "ok.example.com.", "status": "ACTIVE", "project_id": "proj-1"},
                    {"id": "z-err", "name": "err.example.com.", "status": "ERROR", "project_id": "proj-2"}
                ]}),
            ));
        }

        // ObjectStore (Swift)
        if u.contains("swift.cloud.test") {
            return Ok(json_http(
                200,
                json!([{"name": "logs", "count": 42, "bytes": 4096}]),
            ));
        }

        // KeyManager (Barbican)
        if u.contains("barbican.cloud.test") {
            return Ok(json_http(
                200,
                json!({"total": 7, "secrets": [], "orders": [], "containers": []}),
            ));
        }

        // Rating (CloudKitty)
        if u.contains("cloudkitty.cloud.test") {
            if u.contains("/v2/summary") {
                if self.cloudkitty_v1_fallback.load(Ordering::SeqCst) {
                    return Ok(json_http(404, json!({"error": {"message": "no v2"}})));
                }
                return Ok(json_http(
                    200,
                    json!({
                        "total": 1,
                        "columns": ["project_id", "rate"],
                        "results": [["proj-1", 12.5]]
                    }),
                ));
            }
            if u.contains("/v1/report/summary") {
                return Ok(json_http(
                    200,
                    json!({"summary": [{"tenant_id": "proj-1", "rate": "8.25"}]}),
                ));
            }
            return Ok(json_http(200, json!({"versions": {"values": []}})));
        }

        Ok(json_http(404, json!({"error": {"message": "not found"}})))
    }
}

fn full_cloud_job() -> OpenStackCollectionJob {
    OpenStackCollectionJob {
        open_stack_cloud_id: "cloud-1".to_string(),
        cloud_name: "Prod".to_string(),
        auth_url: "https://keystone.cloud.test:5000/v3".to_string(),
        credential: OpenStackCredential::ApplicationCredential {
            id: "ac-1".to_string(),
            secret: "sec-1".to_string(),
        },
        regions: vec!["RegionOne".to_string(), "MissingRegion".to_string()],
        endpoint_interface: "public".to_string(),
        trusted_certificate_fingerprints: vec![],
        collection_interval_in_minutes: 1,
        settings_version: 1,
        options: OpenStackCollectionOptions {
            collect_ports: true,
            port_network_ids: vec!["net-1".to_string()],
            port_project_ids: vec!["proj-1".to_string()],
            collect_project_limits: true,
            swift_recon_addresses: vec!["10.0.0.9:6200".to_string()],
            instance_series_mode: InstanceMetricsMode::Automatic,
            kept_project_ids: vec!["proj-1".to_string()],
        },
    }
}

fn full_cloud_deps(
    cloud: Arc<dyn OpenStackTransport>,
    clock: &Arc<FakeClock>,
    memory: &Arc<OpenStackCollectorMemory>,
    max_payload: Option<usize>,
    summary_limit: Option<usize>,
) -> OpenStackCollectorDeps {
    OpenStackCollectorDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })),
        create_transport: Arc::new(move |_, _| cloud.clone()),
        clock: clock.clone(),
        memory: Arc::clone(memory),
        scope_version: "18.8.0".to_string(),
        max_payload_bytes: max_payload,
        collection_timeout_in_ms: Some(60_000),
        test_timeout_in_ms: Some(60_000),
        request_timeout_in_ms: Some(10_000),
        page_size: Some(100),
        summary_mode_instance_limit: summary_limit,
        rolling_bytes_per_collection: Some(2_000),
    }
}

#[tokio::test]
async fn collect_and_test_openstack_exercise_all_17_services_rolling_and_errors() -> TestResult {
    let cloud = FullOpenStackCloud::new();
    let clock = FakeClock::new(1_700_000_000_000);
    let memory = Arc::new(OpenStackCollectorMemory::new());

    let make_deps = |max_payload: Option<usize>, summary_limit: Option<usize>| {
        full_cloud_deps(cloud.clone(), &clock, &memory, max_payload, summary_limit)
    };
    let job = full_cloud_job();

    // Run 1: Full collection across all 17 services!
    let deps1 = make_deps(None, None);
    let rep1 = collect_openstack(&job, &deps1).await;
    assert_eq!(rep1.status, "Succeeded");
    let sum1 = rep1.summary.as_ref().ok_or("summary 1")?;
    assert_eq!(sum1.hypervisor_count, 1);
    assert_eq!(sum1.instance_count, 2);
    assert_eq!(sum1.network_count, 2);
    assert_eq!(sum1.volume_count, 2);
    assert_eq!(sum1.project_count, 2);
    assert!(sum1.warnings.iter().any(|w| w.contains("MissingRegion")));
    assert!(rep1.resource_logs.as_ref().is_some_and(|l| !l.is_empty()));

    let metrics_text = serde_json::to_string(&rep1.resource_metrics).unwrap_or_default();
    for expected in [
        "openstack_identity_domain_info",
        "openstack_nova_server_status",
        "openstack_nova_quota_cores",
        "openstack_nova_limits_vcpus_max",
        "openstack_placement_resource_total",
        "openstack_neutron_vpn_service",
        "openstack_neutron_l3_agent_of_router",
        "openstack_cinder_volume_status",
        "openstack_glance_image_bytes",
        "openstack_ironic_node",
        "openstack_heat_stack_status",
        "openstack_container_infra_cluster_status",
        "openstack_sharev2_share_status",
        "openstack_loadbalancer_loadbalancer_status",
        "openstack_trove_instance_status",
        "openstack_gnocchi_status_measures_to_process",
        "openstack_designate_zone_status",
        "openstack_object_store_bytes",
        "openstack_barbican_secrets",
        "openstack_cloudkitty_rated",
    ] {
        assert!(
            metrics_text.contains(expected),
            "missing OTLP metric {expected}"
        );
    }

    // Run 2: advance clock by 65s, bump placement generation, enable summary/rolling mode,
    // exercises cached session, Octavia rates, allocation_candidates, NotDue slow services!
    clock.advance(65_000);
    cloud.run_counter.fetch_add(1, Ordering::SeqCst);
    let deps2 = make_deps(None, Some(1)); // 2 instances > 1 => summary + rolling mode!
    let rep2 = collect_openstack(&job, &deps2).await;
    assert_eq!(rep2.status, "Succeeded");
    assert_eq!(
        rep2.summary.as_ref().and_then(|s| s.is_summary_mode),
        Some(true)
    );
    let m2 = serde_json::to_string(&rep2.resource_metrics).unwrap_or_default();
    assert!(m2.contains("openstack_placement_flavor_fits"));

    // Run 3: PayloadTooLarge -> only which APIs answered + Failed!
    clock.advance(65_000);
    let deps_small = make_deps(Some(50), None);
    let rep_large = collect_openstack(&job, &deps_small).await;
    assert_eq!(
        rep_large.error_code,
        Some(OpenStackCollectionErrorCode::PayloadTooLarge)
    );
    assert!(rep_large.resource_metrics.is_some());

    // Run 4: CloudKitty v2 404 -> v1 fallback (with fresh memory) + plain HTTP catalog URL refusal
    let mem2 = Arc::new(OpenStackCollectorMemory::new());
    cloud.cloudkitty_v1_fallback.store(true, Ordering::SeqCst);
    let mut deps_v1 = make_deps(None, None);
    deps_v1.memory = Arc::clone(&mem2);
    let rep_v1 = collect_openstack(&job, &deps_v1).await;
    assert_eq!(rep_v1.status, "Succeeded");

    // Plain HTTP rating endpoint -> PartiallySucceeded (InsecureEndpoint on rating)
    let mem3 = Arc::new(OpenStackCollectorMemory::new());
    cloud.plain_http_rating.store(true, Ordering::SeqCst);
    let mut deps_http = make_deps(None, None);
    deps_http.memory = Arc::clone(&mem3);
    let rep_http = collect_openstack(&job, &deps_http).await;
    assert_eq!(rep_http.status, "PartiallySucceeded");
    assert_eq!(
        rep_http.error_code,
        Some(OpenStackCollectionErrorCode::InsecureEndpoint)
    );

    // test_openstack with plain HTTP rating endpoint + password credential + full access check!
    let test_job = OpenStackConnectionTestJob {
        open_stack_cloud_connection_test_id: "test-1".to_string(),
        auth_url: "https://keystone.cloud.test:5000/v3".to_string(),
        credential: OpenStackCredential::Password {
            username: "ops".to_string(),
            password: "pw".to_string(),
            user_domain_name: "Default".to_string(),
            project_name: "monitoring".to_string(),
            project_domain_name: "Default".to_string(),
        },
        regions: vec!["RegionOne".to_string()],
        endpoint_interface: "public".to_string(),
        trusted_certificate_fingerprints: vec![],
    };
    let t_rep = test_openstack(&test_job, &deps_http).await;
    assert_eq!(t_rep.status, "Failed");
    assert_eq!(
        t_rep.error_code,
        Some(OpenStackCollectionErrorCode::InsecureEndpoint)
    );
    assert!(t_rep.summary.as_ref().is_some_and(|s| !s.reads.is_empty()
        && !s.access_level.is_empty()
        && s.warnings
            .iter()
            .any(|w| w.contains("username and password"))));
    cloud.plain_http_rating.store(false, Ordering::SeqCst);

    let t_ok = test_openstack(&test_job, &deps_http).await;
    assert_eq!(t_ok.status, "Succeeded");

    // All services refused -> NoPermission
    cloud.refuse_all_services.store(true, Ordering::SeqCst);
    let mem4 = Arc::new(OpenStackCollectorMemory::new());
    let mut deps_ref = make_deps(None, None);
    deps_ref.memory = mem4;
    let rep_ref = collect_openstack(&job, &deps_ref).await;
    assert_eq!(
        rep_ref.error_code,
        Some(OpenStackCollectionErrorCode::NoPermission)
    );
    cloud.refuse_all_services.store(false, Ordering::SeqCst);

    // InvalidAddress, NoCatalog, RegionNotFound, Keystone 401 -> backoff, diagnose_password_scope!
    let bad_job = OpenStackCollectionJob {
        auth_url: "http://plain.example:5000".to_string(),
        ..job.clone()
    };
    assert_eq!(
        collect_openstack(&bad_job, &deps1).await.error_code,
        Some(OpenStackCollectionErrorCode::InvalidAddress)
    );
    let bad_test = OpenStackConnectionTestJob {
        auth_url: "http://plain.example:5000".to_string(),
        ..test_job.clone()
    };
    assert_eq!(
        test_openstack(&bad_test, &deps1).await.error_code,
        Some(OpenStackCollectionErrorCode::InvalidAddress)
    );

    let missing_reg_test = OpenStackConnectionTestJob {
        regions: vec!["NoSuchRegion".to_string()],
        ..test_job.clone()
    };
    assert_eq!(
        test_openstack(&missing_reg_test, &deps1).await.error_code,
        Some(OpenStackCollectionErrorCode::RegionNotFound)
    );

    cloud.empty_catalog.store(true, Ordering::SeqCst);
    let mem_nc = Arc::new(OpenStackCollectorMemory::new());
    let mut deps_nc = make_deps(None, None);
    deps_nc.memory = mem_nc;
    assert_eq!(
        collect_openstack(&job, &deps_nc).await.error_code,
        Some(OpenStackCollectionErrorCode::NoCatalog)
    );
    assert_eq!(
        test_openstack(&test_job, &deps_nc).await.error_code,
        Some(OpenStackCollectionErrorCode::NoCatalog)
    );
    cloud.empty_catalog.store(false, Ordering::SeqCst);

    // Keystone 401 -> backoff on collect, and WrongProjectScope via diagnose_password_scope on test!
    cloud.keystone_401.store(true, Ordering::SeqCst);
    cloud.unscoped_ok.store(true, Ordering::SeqCst);
    let mem_bo = Arc::new(OpenStackCollectorMemory::new());
    let mut deps_bo = make_deps(None, None);
    deps_bo.memory = mem_bo;
    assert_eq!(
        collect_openstack(&job, &deps_bo).await.error_code,
        Some(OpenStackCollectionErrorCode::InvalidCredential)
    );
    // Second call hits backoff immediately!
    let bo_rep = collect_openstack(&job, &deps_bo).await;
    assert!(bo_rep
        .error_message
        .as_deref()
        .is_some_and(|m| m.contains("asks again at")));
    assert_eq!(
        test_openstack(&test_job, &deps_bo).await.error_code,
        Some(OpenStackCollectionErrorCode::WrongProjectScope)
    );
    Ok(())
}

/// The metrics of a report whose name is wanted.
fn metrics_named<'a>(
    report: &'a OpenStackCollectionReport,
    is_wanted: impl Fn(&str) -> bool + 'a,
) -> impl Iterator<Item = &'a OpenStackMetric> {
    let entries = report.resource_metrics.iter().flatten();
    let metrics = entries.flat_map(|entry| &entry.scope_metrics[0].metrics);
    metrics.filter(move |metric| is_wanted(&metric.name))
}

/// Whether the rows that a report does not name may be taken for gone: the series of each API
/// says it.
fn vouches_for_rows(report: &OpenStackCollectionReport) -> bool {
    let is_of_an_api = |name: &str| name.ends_with("_up") && !name.ends_with("_recon_up");
    let said: HashSet<bool> = metrics_named(report, is_of_an_api)
        .flat_map(|metric| &metric.gauge.data_points)
        .map(|point| !point.get().contains("vouches_for_rows"))
        .collect();
    assert_eq!(said.len(), 1, "{:?}", report.error_message);
    said.contains(&true)
}

/// A cloud with this many instances, whose names are as long as a label gets.
#[derive(Debug)]
struct ManyInstances {
    cloud: Arc<FullOpenStackCloud>,
    count: usize,
}

#[async_trait]
impl OpenStackTransport for ManyInstances {
    async fn send(
        &self,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        if !request.url.contains("/servers/detail") {
            return self.cloud.send(request).await;
        }
        let long = "名".repeat(1_000);
        let server = |at: usize| {
            json!({
                "id": format!("srv-{at}"), "status": "ACTIVE", "tenant_id": "proj-1",
                "name": long, "OS-EXT-SRV-ATTR:instance_name": long,
                "OS-EXT-SRV-ATTR:hypervisor_hostname": long, "OS-EXT-AZ:availability_zone": long,
            })
        };
        let servers: Vec<Value> = (0..self.count).map(server).collect();
        Ok(json_http(200, json!({ "servers": servers })))
    }
}

/// With the usual limits, which the guide names: 48 MiB an upload and ten uploads a collection.
#[tokio::test]
async fn a_collection_larger_than_one_upload_is_whole_in_several() -> TestResult {
    let count = 4_500;
    let cloud = Arc::new(ManyInstances {
        cloud: FullOpenStackCloud::new(),
        count,
    });
    let clock = FakeClock::new(1_700_000_000_000);
    let memory = Arc::new(OpenStackCollectorMemory::new());
    let deps = full_cloud_deps(cloud, &clock, &memory, None, None);
    let report = collect_openstack(&full_cloud_job(), &deps).await;
    assert_eq!(report.error_message, None);
    assert_eq!(report.status, "Succeeded");

    let uploads = split_openstack_collection_report(report);
    assert_eq!(uploads.len(), 2);
    let mut instances = 0;
    for (at, upload) in uploads.iter().enumerate() {
        let metrics = upload.resource_metrics.as_deref().unwrap_or_default();
        assert!(get_openstack_metrics_size_in_bytes(metrics) <= 48 * 1024 * 1024);
        instances += metrics_named(upload, |name| name == "openstack_nova_server_status")
            .map(|metric| metric.gauge.data_points.len())
            .sum::<usize>();
        let said = upload.summary.as_ref().map(|said| said.instance_count);
        assert_eq!(said, (at == 0).then_some(count));
    }
    assert_eq!(instances, count);

    let most = OPENSTACK_COLLECTION_MAX_TOTAL_PAYLOAD_BYTES;
    assert_eq!(
        (most, format_size(most).as_str()),
        (10 * 48 * 1024 * 1024, "480 MiB")
    );
    Ok(())
}

/// Past the summary size a cloud keeps every instance's series where somebody chose that. The
/// options are as the server hands them out, and a word that is new to this probe changes
/// nothing else.
#[tokio::test]
async fn a_large_cloud_that_keeps_every_instance_is_collected_whole_each_time() -> TestResult {
    for word in ["all", "automatic", "selected", "off", "a newer one"] {
        let clock = FakeClock::new(1_700_000_000_000);
        let memory = Arc::new(OpenStackCollectorMemory::new());
        let deps = full_cloud_deps(FullOpenStackCloud::new(), &clock, &memory, None, Some(1));
        let mut job = full_cloud_job();
        job.options = serde_json::from_value(json!({
            "collectPorts": true, "instanceSeriesMode": word, "keptProjectIds": [],
        }))?;
        assert!(job.options.collect_ports);

        collect_openstack(&job, &deps).await;
        clock.advance(60_000);
        let report = collect_openstack(&job, &deps).await;
        let said = report.summary.as_ref().ok_or("no summary")?;
        let is_whole = word == "all";
        assert_eq!(said.is_summary_mode.is_none(), is_whole, "{word}");
        assert_eq!(said.refresh_cycle_in_minutes.is_none(), is_whole, "{word}");
        let sent = |wanted: &'static str| -> usize {
            metrics_named(&report, move |name| name == wanted)
                .map(|metric| metric.gauge.data_points.len())
                .sum()
        };
        let has_allocations = sent("openstack_placement_resource_provider_allocations") > 0;
        assert_eq!(has_allocations, is_whole, "{word}");
        if is_whole {
            assert_eq!(sent("openstack_nova_server_status"), 2);
        }
    }
    Ok(())
}

/// A cloud whose collection does not go keeps its rows: each API is said to answer, and no row
/// is said to be gone. The card's numbers are of the whole.
#[tokio::test]
async fn a_refused_collection_vouches_for_no_row() -> TestResult {
    let collect = |max_payload| async move {
        let clock = FakeClock::new(1_700_000_000_000);
        let memory = Arc::new(OpenStackCollectorMemory::new());
        let cloud = FullOpenStackCloud::new();
        let deps = full_cloud_deps(cloud, &clock, &memory, max_payload, None);
        collect_openstack(&full_cloud_job(), &deps).await
    };
    let (whole, refused) = (collect(None).await, collect(Some(2_000)).await);
    assert!(vouches_for_rows(&whole));
    assert!(!vouches_for_rows(&refused));

    assert_eq!(
        refused.error_code,
        Some(OpenStackCollectionErrorCode::PayloadTooLarge)
    );
    let message = refused.error_message.as_deref().unwrap_or_default();
    assert!(message.contains("more than the 2 KiB a probe sends for one collection"));
    let is_about_answers = |name: &str| {
        ["up", "scrape_samples_scraped", "scrape_duration_seconds"].contains(&name)
            || name.ends_with("_up")
    };
    assert_eq!(
        metrics_named(&refused, |name| !is_about_answers(name)).count(),
        0
    );
    let numbers = |report: &OpenStackCollectionReport| {
        let said = report.summary.as_ref();
        said.map(|said| (said.instance_count, said.volume_count, said.datapoint_count))
    };
    assert_eq!(numbers(&refused), numbers(&whole));
    Ok(())
}

/// In summary mode each collection has the rows whose turn it is, and those of a refused one
/// come round again only in the next cycle.
#[tokio::test]
async fn after_a_refused_collection_a_cycle_passes_before_one_vouches_again() -> TestResult {
    let clock = FakeClock::new(1_700_000_000_000);
    let memory = Arc::new(OpenStackCollectorMemory::new());
    let cloud = FullOpenStackCloud::new();
    let job = &full_cloud_job();
    let collect = |max_payload| {
        clock.advance(60_000);
        let deps = full_cloud_deps(cloud.clone(), &clock, &memory, max_payload, Some(1));
        async move { collect_openstack(job, &deps).await }
    };
    let cycle_in_ms = |report: &OpenStackCollectionReport| {
        let said = report.summary.as_ref();
        said.and_then(|said| said.refresh_cycle_in_minutes)
            .map(|minutes| minutes as i64 * 60_000)
    };
    let until_one_vouches = || async {
        for _ in 0..200 {
            let report = collect(None).await;
            if cycle_in_ms(&report).is_some() && vouches_for_rows(&report) {
                return Ok(());
            }
        }
        Err("no collection vouches for its rows")
    };

    until_one_vouches().await?;
    let refused_at = clock.now_ms();
    let refused = collect(Some(2_000)).await;
    assert_eq!(
        refused.error_code,
        Some(OpenStackCollectionErrorCode::PayloadTooLarge)
    );
    assert!(!vouches_for_rows(&refused));
    let cycle = cycle_in_ms(&refused).ok_or("not in summary mode")?;
    assert!(cycle > 60_000);
    until_one_vouches().await?;
    assert!(clock.now_ms() - refused_at > cycle);
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. API Check & Lifecycle Check (full pass, guards, overlap, failure/cleanup)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct LifecycleMockCloud {
    server_status_seq: Mutex<Vec<&'static str>>,
    volume_status_seq: Mutex<Vec<&'static str>>,
    sg_delete_409_once: AtomicBool,
    admin_read_leaks: AtomicBool,
    young_leftover: AtomicBool,
    with_cinder: AtomicBool,
    keystone_401: AtomicBool,
}

impl LifecycleMockCloud {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            server_status_seq: Mutex::new(vec!["BUILD", "ACTIVE", "DELETED"]),
            volume_status_seq: Mutex::new(vec![
                "creating",
                "available",
                "attaching",
                "in-use",
                "detaching",
                "available",
            ]),
            sg_delete_409_once: AtomicBool::new(true),
            admin_read_leaks: AtomicBool::new(false),
            young_leftover: AtomicBool::new(false),
            with_cinder: AtomicBool::new(true),
            keystone_401: AtomicBool::new(false),
        })
    }
}

#[async_trait]
impl OpenStackTransport for LifecycleMockCloud {
    async fn send(
        &self,
        req: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let u = req.url.as_str();
        if u.ends_with("/v3/auth/tokens") {
            if self.keystone_401.load(Ordering::SeqCst) {
                return Ok(json_http(401, json!({"error": {"message": "bad cred"}})));
            }
            let mut catalog = vec![
                json!({"type": "identity", "name": "keystone", "endpoints": [{"interface": "public", "region_id": "RegionOne", "url": "https://ks.lc.test:5000/v3"}]}),
                json!({"type": "compute", "name": "nova", "endpoints": [{"interface": "public", "region_id": "RegionOne", "url": "https://nova.lc.test:8774/v2.1"}]}),
                json!({"type": "network", "name": "neutron", "endpoints": [{"interface": "public", "region_id": "RegionOne", "url": "https://neutron.lc.test:9696"}]}),
                json!({"type": "image", "name": "glance", "endpoints": [{"interface": "public", "region_id": "RegionOne", "url": "https://glance.lc.test:9292"}]}),
                json!({"type": "alarming", "name": "aodh", "endpoints": [{"interface": "public", "region_id": "RegionOne", "url": "https://aodh.lc.test:8042"}]}),
                json!({"type": "custom-svc", "name": "custom", "endpoints": [{"interface": "public", "region_id": "RegionOne", "url": "https://custom.lc.test:9999"}]}),
            ];
            if self.with_cinder.load(Ordering::SeqCst) {
                catalog.push(json!({"type": "volumev3", "name": "cinder", "endpoints": [{"interface": "public", "region_id": "RegionOne", "url": "https://cinder.lc.test:8776/v3/proj-canary"}]}));
            }
            let mut resp = json_http(
                201,
                json!({
                    "token": {
                        "expires_at": "2030-01-01T00:00:00.000000Z",
                        "project": {"id": "proj-canary", "name": "canary"},
                        "roles": [{"name": "member"}],
                        "is_admin_project": false,
                        "application_credential": {"restricted": true, "access_rules": []},
                        "catalog": catalog
                    }
                }),
            );
            resp.headers
                .insert("x-subject-token".to_string(), vec!["tok-lc".to_string()]);
            return Ok(resp);
        }

        // Admin-only checks
        if u.contains("ks.lc.test") && u.contains("/projects") {
            if self.admin_read_leaks.load(Ordering::SeqCst) {
                return Ok(json_http(200, json!({"projects": [{"id": "p1"}]})));
            }
            return Ok(json_http(403, json!({"error": {"message": "denied"}})));
        }
        if u.contains("/os-hypervisors") || u.contains("/agents") {
            return Ok(json_http(403, json!({"error": {"message": "denied"}})));
        }

        // API check endpoints
        if u.contains("/auth/projects") {
            return Ok(json_http(200, json!({"projects": []})));
        }
        if u.contains("aodh.lc.test") {
            return Ok(json_http(500, json!({"error": {"message": "aodh down"}})));
        }
        if u.contains("custom.lc.test") {
            return Ok(json_http(404, json!({})));
        }

        // Nova
        if u.contains("nova.lc.test") {
            if req.method == "POST" && u.ends_with("/servers") {
                return Ok(json_http(202, json!({"server": {"id": "srv-lc-1"}})));
            }
            if req.method == "POST" && u.contains("/os-volume_attachments") {
                return Ok(json_http(
                    200,
                    json!({"volumeAttachment": {"id": "vol-lc-1"}}),
                ));
            }
            if req.method == "DELETE" {
                return Ok(json_http(204, json!({})));
            }
            if u.contains("/os-instance-actions") {
                return Ok(json_http(
                    200,
                    json!({"instanceActions": [{"action": "attach_volume", "message": "hypervisor refused"}]}),
                ));
            }
            if u.contains("/servers/srv-lc-1") {
                let mut seq = self.server_status_seq.lock();
                if seq.is_empty() {
                    return Ok(json_http(404, json!({})));
                }
                let st = seq.remove(0);
                if st == "ERROR" {
                    return Ok(json_http(
                        200,
                        json!({"server": {"id": "srv-lc-1", "status": "ERROR", "fault": {"code": 500, "message": "boot boom"}}}),
                    ));
                }
                return Ok(json_http(
                    200,
                    json!({"server": {"id": "srv-lc-1", "status": st, "OS-EXT-STS:task_state": "spawning"}}),
                ));
            }
            if u.contains("/servers") {
                if self.young_leftover.load(Ordering::SeqCst) {
                    return Ok(json_http(
                        200,
                        json!({"servers": [
                            {"id": "srv-young", "name": "oneuptime-check-aaaaaaaaaaaa-20231114221320-abcdef-server", "tenant_id": "proj-canary", "created": "2023-11-14T22:13:20Z"},
                            {"id": "srv-other", "name": "user-vm", "tenant_id": "proj-canary"}
                        ]}),
                    ));
                }
                return Ok(json_http(200, json!({"servers": []})));
            }
            if u.contains("/flavors") {
                return Ok(json_http(
                    200,
                    json!({"flavors": [{"id": "f1", "name": "m1.tiny", "ram": 512, "disk": 1, "vcpus": 1}]}),
                ));
            }
        }

        // Glance
        if u.contains("glance.lc.test") {
            return Ok(json_http(
                200,
                json!({"images": [{"id": "img-c", "name": "cirros-0.6.2", "size": 16_000_000, "min_ram": 64, "min_disk": 1}]}),
            ));
        }

        // Neutron
        if u.contains("neutron.lc.test") {
            if req.method == "POST" && u.ends_with("/security-groups") {
                return Ok(json_http(201, json!({"security_group": {"id": "sg-lc-1"}})));
            }
            if req.method == "POST" && u.ends_with("/security-group-rules") {
                return Ok(json_http(
                    201,
                    json!({"security_group_rule": {"id": "sgr-1"}}),
                ));
            }
            if req.method == "POST" && u.ends_with("/floatingips") {
                return Ok(json_http(
                    201,
                    json!({"floatingip": {"id": "fip-lc-1", "floating_ip_address": "198.51.100.77"}}),
                ));
            }
            if req.method == "DELETE" && u.contains("/security-groups/") {
                if self.sg_delete_409_once.swap(false, Ordering::SeqCst) {
                    return Ok(json_http(
                        409,
                        json!({"NeutronError": {"message": "Security Group in use"}}),
                    ));
                }
                return Ok(json_http(204, json!({})));
            }
            if req.method == "DELETE" {
                return Ok(json_http(204, json!({})));
            }
            if u.contains("/ports") {
                return Ok(json_http(200, json!({"ports": [{"id": "port-lc-1"}]})));
            }
            if u.contains("/floatingips/fip-lc-1") {
                return Ok(json_http(
                    200,
                    json!({"floatingip": {"id": "fip-lc-1", "status": "DOWN"}}),
                ));
            }
            if u.contains("/floatingips") {
                return Ok(json_http(200, json!({"floatingips": []})));
            }
            if u.contains("/security-groups") {
                return Ok(json_http(200, json!({"security_groups": []})));
            }
            if u.contains("/networks") {
                return Ok(json_http(
                    200,
                    json!({"networks": [
                        {"id": "net-priv", "name": "canary-net", "project_id": "proj-canary", "router:external": false, "subnets": ["sub-1"]},
                        {"id": "net-ext", "name": "ext-net", "project_id": "admin", "router:external": true, "subnets": ["sub-ext"]}
                    ]}),
                ));
            }
        }

        // Cinder
        if u.contains("cinder.lc.test") {
            if req.method == "POST" && u.ends_with("/volumes") {
                return Ok(json_http(202, json!({"volume": {"id": "vol-lc-1"}})));
            }
            if req.method == "DELETE" {
                return Ok(json_http(202, json!({})));
            }
            if u.contains("/messages") {
                return Ok(json_http(
                    200,
                    json!({"messages": [{"created_at": "2026-01-01T00:00:01", "user_message": "No valid backend"}]}),
                ));
            }
            if u.contains("/volumes/vol-lc-1") {
                let mut seq = self.volume_status_seq.lock();
                if seq.is_empty() {
                    return Ok(json_http(404, json!({})));
                }
                let st = seq.remove(0);
                return Ok(json_http(
                    200,
                    json!({"volume": {"id": "vol-lc-1", "status": st}}),
                ));
            }
            if u.contains("/volumes") {
                return Ok(json_http(200, json!({"volumes": []})));
            }
        }

        Ok(json_http(200, json!({})))
    }
}

#[tokio::test]
async fn api_check_and_lifecycle_check_cover_full_pass_guards_failures_and_cleanup() -> TestResult {
    let cloud = LifecycleMockCloud::new();
    let clock = FakeClock::new(1_700_000_000_000);
    let backoff = Arc::new(OpenStackBackoffMemory::default());
    let ping_calls = Arc::new(AtomicUsize::new(0));
    let ping_ok = Arc::new(AtomicBool::new(true));

    let make_deps = || {
        let cloud = Arc::clone(&cloud);
        let ping_calls = Arc::clone(&ping_calls);
        let ping_ok = Arc::clone(&ping_ok);
        OpenStackCheckDeps {
            resolve: Arc::new(|_| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })
            }),
            create_transport: Arc::new(move |_, _, on_cert| {
                if let Some(cb) = on_cert {
                    cb(OpenStackPresentedCertificate {
                        fingerprint256: "AA:BB".to_string(),
                        subject: "CN=ks.lc.test".to_string(),
                        issuer: "CN=CA".to_string(),
                        valid_from: Some("2025-01-01T00:00:00Z".to_string()),
                        valid_to: Some("2027-01-01T00:00:00Z".to_string()),
                        subject_alt_name: None,
                        is_self_signed: false,
                        verification_error: None,
                        host: Some("ks.lc.test".to_string()),
                        port: Some(5000),
                    });
                }
                cloud.clone()
            }),
            clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
            ping: Arc::new(move |_, _| {
                let n = ping_calls.fetch_add(1, Ordering::SeqCst);
                let allow = ping_ok.load(Ordering::SeqCst);
                Box::pin(async move { allow && n >= 1 })
            }),
            random_hex: Arc::new(|_| "abcdef".to_string()),
            random_uuid: Arc::new(|| "11111111-2222-3333-4444-555555555555".to_string()),
            backoff: Arc::clone(&backoff),
            user_agent: "probe-test/1".to_string(),
            report_retry_delay: Duration::from_millis(1),
        }
    };

    // 1. API check: full pass + missing region warning + certificate capture + invalid address + 401 backoff
    let api_job = OpenStackApiCheckJob {
        open_stack_cloud_check_id: "api-chk-1".to_string(),
        open_stack_cloud_id: "c1".to_string(),
        cloud_name: "Prod".to_string(),
        auth_url: "https://ks.lc.test:5000/v3".to_string(),
        regions: vec!["RegionOne".to_string(), "GhostRegion".to_string()],
        endpoint_interface: "public".to_string(),
        trusted_certificate_fingerprints: vec![],
        interval_in_minutes: 5,
        settings_version: 1,
        credential: OpenStackCredential::ApplicationCredential {
            id: "ac".to_string(),
            secret: "sec".to_string(),
        },
    };
    let deps = make_deps();
    let api_res = run_openstack_api_check(&api_job, &deps).await;
    assert_eq!(api_res.token.status, "Passed");
    assert!(api_res.warnings.iter().any(|w| w.contains("GhostRegion")));
    assert!(!api_res.certificates.is_empty());
    assert!(api_res
        .services
        .iter()
        .any(|s| s.service_type == "alarming" && s.outcome == "Failing"));
    assert!(api_res
        .services
        .iter()
        .any(|s| s.service_type == "custom-svc" && s.outcome == "Answered"));

    let bad_api_job = OpenStackApiCheckJob {
        auth_url: "http://bad".to_string(),
        ..api_job.clone()
    };
    assert_eq!(
        run_openstack_api_check(&bad_api_job, &deps)
            .await
            .token
            .error_code,
        Some(OpenStackCollectionErrorCode::InvalidAddress)
    );

    // 2. Lifecycle check FULL END-TO-END PASS: boot + SG + FIP + ping retry + volume create/attach/detach/delete + SG 409 retry!
    let lc_job = OpenStackLifecycleCheckJob {
        open_stack_cloud_check_id: "lc-1".to_string(),
        open_stack_cloud_id: "c1".to_string(),
        cloud_name: "Prod".to_string(),
        auth_url: "https://ks.lc.test:5000/v3".to_string(),
        regions: vec!["RegionOne".to_string(), "NoSuchRegion".to_string()],
        endpoint_interface: "public".to_string(),
        trusted_certificate_fingerprints: vec![],
        settings_version: 1,
        credential: OpenStackCredential::ApplicationCredential {
            id: "ac".to_string(),
            secret: "sec".to_string(),
        },
        interval_in_minutes: 15,
        check_key: "aaaaaaaaaaaa".to_string(),
        expected_project_name: "canary".to_string(),
        pinned_project_id: Some("proj-canary".to_string()),
        options: OpenStackLifecycleCheckOptions {
            is_floating_ip_enabled: true,
            is_volume_enabled: true,
            volume_size_in_gib: Some(2),
            volume_type: Some("ssd".to_string()),
            ..Default::default()
        },
        os_profiler_key: Some("hmac-secret".to_string()),
        is_sweep_only: false,
    };
    let runs = run_openstack_lifecycle_check(&lc_job, &deps).await;
    assert_eq!(runs.len(), 2);
    let r1 = runs
        .iter()
        .find(|r| r.region_name == "RegionOne")
        .ok_or("r1")?;
    assert_eq!(r1.status, "Succeeded");
    assert_eq!(
        r1.trace_id.as_deref(),
        Some("11111111222233334444555555555555")
    );
    assert_eq!(
        r1.phases.get("floating_ip").map(String::as_str),
        Some("Passed")
    );
    assert_eq!(r1.phases.get("volume").map(String::as_str), Some("Passed"));
    assert_eq!(r1.phases.get("cleanup").map(String::as_str), Some("Passed"));
    let r2 = runs
        .iter()
        .find(|r| r.region_name == "NoSuchRegion")
        .ok_or("r2")?;
    assert_eq!(r2.status, "Failed");

    // 3. Overlap guard -> Skipped (with non-owned server warning!)
    cloud.young_leftover.store(true, Ordering::SeqCst);
    let single_job = OpenStackLifecycleCheckJob {
        regions: vec!["RegionOne".to_string()],
        ..lc_job.clone()
    };
    let skipped = run_openstack_lifecycle_check(&single_job, &deps).await;
    assert_eq!(skipped[0].status, "Skipped");
    assert!(skipped[0]
        .warnings
        .iter()
        .any(|w| w.contains("not a project of its own")));
    cloud.young_leftover.store(false, Ordering::SeqCst);

    // 4. Behavioral credential check refusal (admin read returns rows)
    cloud.admin_read_leaks.store(true, Ordering::SeqCst);
    let refused = run_openstack_lifecycle_check(&single_job, &deps).await;
    assert_eq!(refused[0].status, "Refused");
    cloud.admin_read_leaks.store(false, Ordering::SeqCst);

    // 5. Server ERROR fault + cleanup, and volume error + ping timeout + missing cinder warning!
    *cloud.server_status_seq.lock() = vec!["ERROR"];
    let srv_err = run_openstack_lifecycle_check(&single_job, &deps).await;
    assert_eq!(srv_err[0].status, "Failed");
    assert_eq!(srv_err[0].failed_step.as_deref(), Some("server_active"));

    // Volume error + ping timeout!
    *cloud.server_status_seq.lock() = vec!["ACTIVE"];
    *cloud.volume_status_seq.lock() = vec!["error"];
    ping_ok.store(false, Ordering::SeqCst);
    let vol_err = run_openstack_lifecycle_check(&single_job, &deps).await;
    assert_eq!(vol_err[0].status, "Failed");
    assert!(vol_err[0]
        .steps
        .iter()
        .any(|s| s.step == "ping" && s.status == "Failed"));
    assert!(vol_err[0]
        .steps
        .iter()
        .any(|s| s.step == "volume_create" && s.status == "Failed"));

    // No cinder service warning
    cloud.with_cinder.store(false, Ordering::SeqCst);
    *cloud.server_status_seq.lock() = vec!["ACTIVE"];
    ping_ok.store(true, Ordering::SeqCst);
    let no_cinder = run_openstack_lifecycle_check(&single_job, &deps).await;
    assert!(no_cinder[0]
        .warnings
        .iter()
        .any(|w| w.contains("no Cinder")));

    // Keystone 401 -> backoff on both API check & lifecycle check
    cloud.keystone_401.store(true, Ordering::SeqCst);
    let api_401 = run_openstack_api_check(&api_job, &deps).await;
    assert_eq!(
        api_401.token.error_code,
        Some(OpenStackCollectionErrorCode::InvalidCredential)
    );
    let api_bo = run_openstack_api_check(&api_job, &deps).await;
    assert_eq!(api_bo.token.status, "BackingOff");

    let lc_401 = run_openstack_lifecycle_check(&single_job, &deps).await;
    assert_eq!(lc_401[0].status, "Failed");
    let lc_bo = run_openstack_lifecycle_check(&single_job, &deps).await;
    assert_eq!(lc_bo[0].status, "Failed");

    // Token refusal guard unit checks
    let base_tok = OpenStackToken {
        id: "t".to_string(),
        expires_at: None,
        project_id: Some("p1".to_string()),
        project_name: Some("canary".to_string()),
        role_names: vec!["member".to_string()],
        is_admin_project: false,
        is_unrestricted: false,
        has_access_rules: false,
        catalog: vec![],
    };
    assert!(get_openstack_check_token_refusal(&base_tok, "canary", Some("p1")).is_none());
    assert!(get_openstack_check_token_refusal(
        &OpenStackToken {
            project_id: None,
            ..base_tok.clone()
        },
        "canary",
        None
    )
    .is_some());
    assert!(get_openstack_check_token_refusal(&base_tok, "  ", None).is_some());
    assert!(get_openstack_check_token_refusal(&base_tok, "admin", None).is_some());
    assert!(get_openstack_check_token_refusal(&base_tok, "other", None).is_some());
    assert!(get_openstack_check_token_refusal(&base_tok, "canary", Some("p-old")).is_some());
    assert!(get_openstack_check_token_refusal(
        &OpenStackToken {
            is_admin_project: true,
            ..base_tok.clone()
        },
        "canary",
        None
    )
    .is_some());
    assert!(get_openstack_check_token_refusal(
        &OpenStackToken {
            role_names: vec!["admin".to_string()],
            ..base_tok.clone()
        },
        "canary",
        None
    )
    .is_some());
    assert!(get_openstack_check_token_refusal(
        &OpenStackToken {
            is_unrestricted: true,
            ..base_tok
        },
        "canary",
        None
    )
    .is_some());
    assert!(is_openstack_role_refused("CloudAdmin"));
    assert!(!is_openstack_role_refused("member"));
    assert_eq!(judge_openstack_api_answer(500, true, false), "Failing");
    assert_eq!(judge_openstack_api_answer(401, true, true), "Refused");
    assert_eq!(judge_openstack_api_answer(401, true, false), "Failing");
    assert_eq!(judge_openstack_api_answer(403, true, false), "Refused");
    assert_eq!(judge_openstack_api_answer(404, true, false), "Failing");
    assert_eq!(judge_openstack_api_answer(404, false, false), "Answered");
    assert_eq!(judge_openstack_api_answer(200, true, false), "Answered");
    assert!(bound_fault_message(&"a".repeat(1200)).ends_with('…'));
    assert!(!ping_openstack_address("127.0.0.1".to_string(), 1000).await);
    assert!(!ping_openstack_address("not-an-ip".to_string(), 1000).await);
    // A run takes nine tenths of its interval at the most, and never more than 40 minutes; what
    // it left behind is taken away after two intervals. No interval is shorter than the least.
    let least = 15 * 60_000;
    assert_eq!(get_openstack_lifecycle_run_budget_in_ms(1), least * 9 / 10);
    assert_eq!(get_openstack_lifecycle_run_budget_in_ms(120), 40 * 60_000);
    assert_eq!(get_openstack_janitor_age_in_ms(1), least * 2);
    assert_eq!(CheckResourceKind::Server.as_str(), "server");
    assert_eq!(CheckResourceKind::Volume.as_str(), "volume");
    assert_eq!(CheckResourceKind::FloatingIp.as_str(), "floating_ip");
    assert_eq!(CheckResourceKind::SecurityGroup.as_str(), "security_group");
    assert!(
        OpenStackOwnedResource::from_row(CheckResourceKind::Server, &json!({}), "a", "p", 0)
            .is_none()
    );
    let _ = OpenStackCheckDeps::live(backoff, TrustedCas::default());
    let _ =
        plan_openstack_api_check_reads(&[], &["R1".to_string()], "public", "https://ks:5000/v3");
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. client.rs, transport.rs, keystone.rs, types/helpers.rs, access_check.rs
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ScriptedOsTransport {
    responses: Mutex<Vec<Result<OpenStackHttpResponse, OpenStackTransportError>>>,
}

impl ScriptedOsTransport {
    fn new(responses: Vec<Result<OpenStackHttpResponse, OpenStackTransportError>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses),
        })
    }
}

#[async_trait]
impl OpenStackTransport for ScriptedOsTransport {
    async fn send(
        &self,
        _req: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let mut q = self.responses.lock();
        if q.is_empty() {
            return Err(OpenStackTransportError::ConnectionRefused(
                "empty".to_string(),
            ));
        }
        q.remove(0)
    }
}

#[tokio::test]
async fn client_paging_retries_pacing_runs_and_rolling_send_cover_all_branches() -> TestResult {
    assert_eq!(encode_uri_component("a b/c"), "a%20b%2Fc");
    assert_eq!(
        build_openstack_query_string(&[
            ("k".to_string(), OpenStackQueryValue::str("v 1")),
            (
                "f".to_string(),
                OpenStackQueryValue::list(vec!["a".to_string(), "b".to_string()])
            )
        ]),
        "?k=v%201&f=a&f=b"
    );
    assert_eq!(take_read_turn(&[1, 2, 3], 0, 0), (vec![], 0));
    assert_eq!(take_read_turn(&[1, 2, 3, 4], 2, 3), (vec![4, 1], 1));
    assert_eq!(get_openstack_slow_service_every_minutes(1), 5);
    let (automatic, all) = (InstanceMetricsMode::Automatic, InstanceMetricsMode::All);
    assert!(is_openstack_summary_mode(automatic, 6000, None));
    assert!(!is_openstack_summary_mode(all, 6000, None));
    assert_eq!(get_openstack_rolling_turns(100, Some(0)), 1);
    assert!(get_openstack_rolling_turns(50_000, Some(1000)) == 30);

    let clock = FakeClock::new(10_000);
    let tok = OpenStackToken {
        id: "tok-1".to_string(),
        expires_at: None,
        project_id: Some("p1".to_string()),
        project_name: Some("proj".to_string()),
        role_names: vec![],
        is_admin_project: false,
        is_unrestricted: false,
        has_access_rules: false,
        catalog: vec![],
    };
    let tok_renew = OpenStackToken {
        id: "tok-2".to_string(),
        ..tok.clone()
    };
    let session = Arc::new(OpenStackKeystoneSession::new(
        tok,
        false,
        HashSet::new(),
        Arc::new(move || {
            let t = tok_renew.clone();
            Box::pin(async move { Ok(t) })
        }),
    ));

    // Exercise: ECONNRESET retry, 401 renew + retry, 429 Retry-After retry, 403/404/500/non-JSON,
    // and paging modes (Links, Next, Offset, BodyLinks array & object, BareList, repeated-marker guard)!
    let tx = ScriptedOsTransport::new(vec![
        Err(OpenStackTransportError::ConnectionFailed {
            code: "ECONNRESET".to_string(),
            message: "reset".to_string(),
        }),
        Ok(json_http(401, json!({"error": {"message": "expired"}}))),
        Ok(json_http(429, json!({"error": {"message": "slow down"}}))),
        Ok(json_http(200, json!({"ok": true}))),
        // 403, 404, non-JSON
        Ok(json_http(403, json!({"message": "denied"}))),
        Ok(json_http(404, json!({}))),
        Ok(OpenStackHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: "not-json".to_string(),
        }),
        // Paging: Next (2 pages)
        Ok(json_http(
            200,
            json!({"images": [{"id": "i1"}], "next": "/v2/images?marker=i1"}),
        )),
        Ok(json_http(200, json!({"images": [{"id": "i2"}]}))),
        // Paging: Offset (2 pages)
        Ok(json_http(
            200,
            json!({"shares": [{"id": "s1"}], "shares_links": [{"rel": "next"}]}),
        )),
        Ok(json_http(200, json!({"shares": [{"id": "s2"}]}))),
        // Paging: BodyLinks (object with next -> array without next)
        Ok(json_http(
            200,
            json!({"zones": [{"id": "z1"}], "links": {"next": "/v2/zones?marker=z1"}}),
        )),
        Ok(json_http(
            200,
            json!({"zones": [{"id": "z2"}], "links": []}),
        )),
        // Paging: BareList (2 items = page_size -> fetches next page -> empty)
        Ok(json_http(200, json!([{"name": "c1"}, {"name": "c2"}]))),
        Ok(OpenStackHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: "".to_string(),
        }),
        // Paging: repeated marker -> Malformed guard!
        Ok(json_http(
            200,
            json!({"items": [{"id": "same"}], "items_links": [{"rel": "next"}]}),
        )),
        Ok(json_http(
            200,
            json!({"items": [{"id": "same"}], "items_links": [{"rel": "next"}]}),
        )),
    ]);

    let client = Arc::new(OpenStackServiceClient::new(OpenStackServiceClientOptions {
        service: OpenStackServiceType::Compute,
        region_name: "RegionOne".to_string(),
        base_url: "https://nova.test:8774/v2.1".to_string(),
        transport: tx,
        clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
        deadline_at: 1_000_000,
        session: Arc::clone(&session),
        user_agent: "ua".to_string(),
        request_timeout_in_ms: Some(5000),
        headers: BTreeMap::new(),
        page_size: Some(2),
        usual_answer_in_ms: Some(500.0),
    }));
    client.set_header("X-Test", "1");

    assert!(client
        .get(OpenStackGetOptions {
            read: "r".to_string(),
            path: Some("/ok".to_string()),
            ..Default::default()
        })
        .await
        .is_ok());
    assert!(matches!(
        client
            .get(OpenStackGetOptions {
                read: "r".to_string(),
                path: Some("/403".to_string()),
                ..Default::default()
            })
            .await,
        Err(OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Refused,
            ..
        })
    ));
    assert!(matches!(
        client
            .get(OpenStackGetOptions {
                read: "r".to_string(),
                path: Some("/404".to_string()),
                ..Default::default()
            })
            .await,
        Err(OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Absent,
            ..
        })
    ));
    assert!(matches!(
        client
            .get(OpenStackGetOptions {
                read: "r".to_string(),
                path: Some("/bad".to_string()),
                ..Default::default()
            })
            .await,
        Err(OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Malformed,
            ..
        })
    ));

    assert_eq!(
        client
            .list(OpenStackListOptions {
                read: "imgs".into(),
                path: "/images".into(),
                key: "images".into(),
                paging: OpenStackPaging::Next,
                query: vec![],
                id_field: None,
                url: None
            })
            .await
            .map_err(|e| e.to_string())?
            .items
            .len(),
        2
    );
    assert_eq!(
        client
            .list(OpenStackListOptions {
                read: "sh".into(),
                path: "/shares".into(),
                key: "shares".into(),
                paging: OpenStackPaging::Offset,
                query: vec![],
                id_field: None,
                url: None
            })
            .await
            .map_err(|e| e.to_string())?
            .items
            .len(),
        2
    );
    assert_eq!(
        client
            .list(OpenStackListOptions {
                read: "z".into(),
                path: "/zones".into(),
                key: "zones".into(),
                paging: OpenStackPaging::BodyLinks,
                query: vec![],
                id_field: None,
                url: None
            })
            .await
            .map_err(|e| e.to_string())?
            .items
            .len(),
        2
    );
    assert_eq!(
        client
            .list(OpenStackListOptions {
                read: "c".into(),
                path: "/".into(),
                key: "containers".into(),
                paging: OpenStackPaging::BareList,
                query: vec![],
                id_field: Some("name".into()),
                url: None
            })
            .await
            .map_err(|e| e.to_string())?
            .items
            .len(),
        2
    );
    assert!(client
        .list(OpenStackListOptions {
            read: "loop".into(),
            path: "/items".into(),
            key: "items".into(),
            paging: OpenStackPaging::Links,
            query: vec![],
            id_field: None,
            url: None
        })
        .await
        .is_err());

    // OpenStackServiceRun outcomes + circuit breaker after 2 consecutive failures + mark_out_of_time
    let run = OpenStackServiceRun::new(
        OpenStackServiceType::Compute,
        "RegionOne".to_string(),
        Arc::clone(&client),
    );
    let _ = run
        .read(OpenStackReadSpec::inventory("r1"), || async {
            Err::<(), _>(OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Refused,
                status: 403,
                url: "https://x".to_string(),
                message: "denied".to_string(),
            })
        })
        .await;
    assert_eq!(run.outcome(), OpenStackServiceOutcome::Refused);
    let _ = run
        .read(OpenStackReadSpec::inventory("r2"), || async {
            Err::<(), _>(OpenStackTransportError::ConnectionRefused(
                "down".to_string(),
            ))
        })
        .await;
    let _ = run
        .read(OpenStackReadSpec::inventory("r3"), || async {
            Err::<(), _>(OpenStackTransportError::ConnectionRefused(
                "down".to_string(),
            ))
        })
        .await;
    assert!(run.is_stopped());
    let _ = run
        .read(OpenStackReadSpec::metric("r4"), || async {
            Ok::<(), _>(())
        })
        .await;
    assert_eq!(
        run.reads().last().map(|r| r.state),
        Some(OpenStackReadState::Skipped)
    );
    run.mark_out_of_time("timeout".to_string());
    assert!(run.is_out_of_time());
    assert!(run.must_back_off());
    assert!(!run.is_api_up());

    // OpenStackReadTurns & OpenStackRollingSend
    let mem = Arc::new(OpenStackCollectorMemory::new());
    let turns = OpenStackReadTurns::<String>::new(mem, "turns-k".to_string(), 1000);
    turns
        .read(
            &["a".to_string(), "b".to_string()],
            1,
            Clone::clone,
            |x| async move { Ok(x.to_uppercase()) },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(turns.get_record("a").as_deref(), Some("A"));

    assert!(is_series_kept_in_summary_mode(
        "openstack_cinder_volume_gb",
        Some("error"),
        None,
        &HashSet::new()
    ));

    let mut rstate = OpenStackRollingState::default();
    start_openstack_rolling_cycle(&mut rstate, 0, 3, 60_000);
    assert!(!gets_to_vouch_for_rows(Some(&rstate), 10_000));
    assert!(gets_to_vouch_for_rows(Some(&rstate), 200_000));
    {
        let mut gate = OpenStackRollingSend::new(&mut rstate, 60_000, HashSet::new());
        let _ = gate.should_send(
            "openstack_neutron_network",
            &[("id", "n1"), ("status", "ACTIVE")],
            Some(0.0),
        );
        assert!(gate.should_send(
            "openstack_neutron_network",
            &[
                ("id", "n-ext"),
                ("is_external", "true"),
                ("status", "ACTIVE")
            ],
            Some(0.0)
        ));
        let _ = gate.should_send(
            "openstack_neutron_network",
            &[("id", "n1"), ("status", "ERROR")],
            Some(3.0),
        );
    }
    // Shrinking cycle & stopping cycle & sweeping stale entries
    start_openstack_rolling_cycle(&mut rstate, 100_000, 2, 60_000);
    {
        let mut gate = OpenStackRollingSend::new(&mut rstate, 20_000_000, HashSet::new());
        let _ = gate.should_send(
            "openstack_glance_image_bytes",
            &[("id", "img-1")],
            Some(100.0),
        );
    }
    stop_openstack_rolling_cycle(&mut rstate, 20_000_000, 60_000);
    assert!(!rstate.is_active);
    let _ = share_of_cycle("part-1");
    Ok(())
}

#[tokio::test]
async fn transport_keystone_helpers_access_and_split_cover_all_edge_cases() -> TestResult {
    // classify_openstack_error every variant & POSIX error code
    let cert = Box::new(OpenStackPresentedCertificate {
        fingerprint256: "AA:BB".to_string(),
        subject: "CN=ks".to_string(),
        issuer: "CN=ca".to_string(),
        valid_from: None,
        valid_to: None,
        subject_alt_name: None,
        is_self_signed: true,
        verification_error: None,
        host: Some("ks".to_string()),
        port: Some(5000),
    });
    for (err, expected) in [
        (
            OpenStackTransportError::CertificateUntrusted {
                message: "u".into(),
                cert: cert.clone(),
            },
            OpenStackCollectionErrorCode::UntrustedCertificate,
        ),
        (
            OpenStackTransportError::CertificateChanged {
                message: "c".into(),
                cert,
            },
            OpenStackCollectionErrorCode::CertificateChanged,
        ),
        (
            OpenStackTransportError::EndpointRefused {
                kind: "forbidden",
                message: "f".into(),
            },
            OpenStackCollectionErrorCode::AddressNotAllowed,
        ),
        (
            OpenStackTransportError::EndpointRefused {
                kind: "insecure",
                message: "i".into(),
            },
            OpenStackCollectionErrorCode::InsecureEndpoint,
        ),
        (
            OpenStackTransportError::EndpointRefused {
                kind: "invalid",
                message: "x".into(),
            },
            OpenStackCollectionErrorCode::InvalidAddress,
        ),
        (
            OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Overloaded,
                status: 429,
                url: "u".into(),
                message: "m".into(),
            },
            OpenStackCollectionErrorCode::ServiceOverloaded,
        ),
        (
            OpenStackTransportError::BudgetExceeded("b".into()),
            OpenStackCollectionErrorCode::TimedOut,
        ),
        (
            OpenStackTransportError::ConnectTimedOut("t".into()),
            OpenStackCollectionErrorCode::ConnectionTimedOut,
        ),
        (
            OpenStackTransportError::RequestTimedOut("r".into()),
            OpenStackCollectionErrorCode::TimedOut,
        ),
        (
            OpenStackTransportError::ResponseTooLarge("big".into()),
            OpenStackCollectionErrorCode::ApiError,
        ),
        (
            OpenStackTransportError::AddressNotFound {
                host: "".into(),
                detail: "d".into(),
            },
            OpenStackCollectionErrorCode::AddressNotFound,
        ),
        (
            OpenStackTransportError::AddressNotAllowed {
                host: "".into(),
                detail: "d".into(),
            },
            OpenStackCollectionErrorCode::AddressNotAllowed,
        ),
        (
            OpenStackTransportError::ConnectionRefused("cr".into()),
            OpenStackCollectionErrorCode::ConnectionRefused,
        ),
        (
            OpenStackTransportError::TlsFailed("tf".into()),
            OpenStackCollectionErrorCode::TlsFailed,
        ),
        (
            OpenStackTransportError::ConnectionFailed {
                code: "ENOTFOUND".into(),
                message: "m".into(),
            },
            OpenStackCollectionErrorCode::AddressNotFound,
        ),
        (
            OpenStackTransportError::ConnectionFailed {
                code: "ECONNREFUSED".into(),
                message: "m".into(),
            },
            OpenStackCollectionErrorCode::ConnectionRefused,
        ),
        (
            OpenStackTransportError::ConnectionFailed {
                code: "ETIMEDOUT".into(),
                message: "m".into(),
            },
            OpenStackCollectionErrorCode::ConnectionTimedOut,
        ),
        (
            OpenStackTransportError::ConnectionFailed {
                code: "ECONNRESET".into(),
                message: "m".into(),
            },
            OpenStackCollectionErrorCode::ConnectionFailed,
        ),
        (
            OpenStackTransportError::ConnectionFailed {
                code: "ERR_SSL_BAD".into(),
                message: "m".into(),
            },
            OpenStackCollectionErrorCode::TlsFailed,
        ),
        (
            OpenStackTransportError::ConnectionFailed {
                code: "UNKNOWN".into(),
                message: "m".into(),
            },
            OpenStackCollectionErrorCode::Internal,
        ),
    ] {
        assert!(!format!("{err}").is_empty());
        assert_eq!(
            classify_openstack_error(&err, "ks.lab", 5000).code,
            expected
        );
    }

    assert!(
        read_error_message(&format!(r#"{{"message":"{}"}}"#, "x".repeat(400)))
            .is_some_and(|m| m.ends_with('…'))
    );
    assert!(read_error_message("").is_none());

    // judge_openstack_certificate & resolve_openstack_url & LiveOpenStackTransport
    let sample = b"os-cert-bytes";
    let fp = sha256_fingerprint_der(sample);
    assert!(judge_openstack_certificate(sample, false, Some("self"), &[fp], "ks", 5000).is_ok());
    assert!(judge_openstack_certificate(
        sample,
        false,
        Some("self"),
        &["00:11".to_string()],
        "ks",
        5000
    )
    .is_err());
    assert!(judge_openstack_certificate(b"", false, None, &[], "ks", 5000).is_err());
    assert!(judge_openstack_certificate(sample, false, Some("self"), &[], "ks", 5000).is_err());

    assert!(resolve_openstack_url("not-a-url").await.is_err());
    assert!(matches!(
        resolve_openstack_url("https://127.0.0.1:5000").await,
        Err(OpenStackTransportError::AddressNotAllowed { .. })
    ));
    assert!(matches!(
        resolve_openstack_url("https://no-such-host.invalid:5000").await,
        Err(OpenStackTransportError::AddressNotFound { .. })
    ));
    assert!(resolve_openstack_url("https://10.1.2.3:5000").await.is_ok());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let closed_port = listener.local_addr()?.port();
    drop(listener);
    let live_tx = LiveOpenStackTransport::new(
        vec![],
        Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]) })),
        Duration::from_secs(2),
        1024 * 1024,
        TrustedCas::default(),
        None,
    );
    assert!(format!("{live_tx:?}").contains("LiveOpenStackTransport"));
    // Refused catalog URL (plain HTTP non-recon)
    assert!(matches!(
        live_tx
            .send(OpenStackHttpRequest {
                method: "GET".to_string(),
                url: format!("http://10.0.0.1:{closed_port}/v3/projects"),
                headers: BTreeMap::new(),
                body: None,
                timeout_in_ms: 2000,
            })
            .await,
        Err(OpenStackTransportError::EndpointRefused {
            kind: "insecure",
            ..
        })
    ));
    // Swift /recon plain HTTP hits closed port -> ConnectionRefused
    assert!(matches!(
        live_tx
            .send(OpenStackHttpRequest {
                method: "GET".to_string(),
                url: format!("http://10.0.0.1:{closed_port}/recon/ringmd5"),
                headers: BTreeMap::new(),
                body: None,
                timeout_in_ms: 2000,
            })
            .await,
        Err(OpenStackTransportError::ConnectionRefused(_))
    ));
    assert!(!is_swift_recon_request(&OpenStackHttpRequest {
        method: "POST".into(),
        url: "http://10.0.0.1/recon/ringmd5".into(),
        headers: BTreeMap::new(),
        body: None,
        timeout_in_ms: 1000,
    }));

    // Keystone login error codes (403, 503, 404, missing token, non-JSON, missing token obj)
    let ks_tx = ScriptedOsTransport::new(vec![
        Ok(json_http(403, json!({"error": {"message": "locked"}}))),
        Ok(json_http(503, json!({"error": {"message": "overloaded"}}))),
        Ok(json_http(404, json!({}))),
        Ok(json_http(201, json!({"token": {}}))), // missing x-subject-token
        Ok(OpenStackHttpResponse {
            status: 201,
            headers: BTreeMap::from([("x-subject-token".into(), vec!["t".into()])]),
            body: "bad".into(),
        }),
        Ok(OpenStackHttpResponse {
            status: 201,
            headers: BTreeMap::from([("x-subject-token".into(), vec!["t".into()])]),
            body: "{}".into(),
        }),
    ]);
    let cred = OpenStackCredential::ApplicationCredential {
        id: "id".into(),
        secret: "sec".into(),
    };
    for _ in 0..6 {
        assert!(
            keystone_login("https://ks:5000", &cred, ks_tx.as_ref(), "ua", None)
                .await
                .is_err()
        );
    }
    let _ = diagnose_password_scope("https://ks:5000", &cred, ks_tx.as_ref(), "ua").await;
    revoke_keystone_token("https://ks:5000", "tok", ks_tx.as_ref(), "ua").await;
    assert!(compute_retry_delay_in_ms(1, Some("5"), 1000, 0.5) >= 5000);
    assert!(compute_retry_delay_in_ms(1, None, 1000, 0.5) > 0);
    assert_eq!(
        to_openstack_service_base_url(OpenStackServiceType::Network, "https://n:9696"),
        "https://n:9696/v2.0"
    );
    assert_eq!(
        to_openstack_service_base_url(OpenStackServiceType::Image, "https://g:9292"),
        "https://g:9292/v2"
    );
    assert_eq!(
        get_openstack_compute_root_url("https://nova:8774/compute/v2.1/p1"),
        "https://nova:8774/compute/"
    );
    for svc in SERVICES_IN_ORDER {
        assert!(!catalog_types_for(svc).is_empty());
        assert_eq!(
            service_of_catalog_type(catalog_types_for(svc)[0]),
            Some(svc)
        );
    }
    let _ = find_openstack_endpoint(
        &[OpenStackCatalogService {
            service_type: "identity".into(),
            name: "ks".into(),
            endpoints: vec![OpenStackCatalogEndpoint {
                interface_name: "public".into(),
                region_name: "R1".into(),
                url: "https://ks:5000/v3".into(),
            }],
        }],
        OpenStackServiceType::Identity,
        "R1",
        "public",
    );
    assert_eq!(get_openstack_catalog_regions(&[]), Vec::<String>::new());

    // URL normalization, catalog refusal, check names, trace signing, RBD, CloudKitty, report split
    assert!(normalize_openstack_auth_url("").is_err());
    assert!(normalize_openstack_auth_url(&"a".repeat(2100)).is_err());
    assert!(normalize_openstack_auth_url("https://a b.com").is_err());
    assert!(normalize_openstack_auth_url("ftp://ks.lab").is_err());
    assert!(normalize_openstack_auth_url("https://u:p@ks.lab").is_err());
    assert!(normalize_openstack_auth_url("https://ks.lab?x=1").is_err());
    assert!(normalize_openstack_auth_url("https://127.0.0.1:5000").is_err());
    assert_eq!(
        normalize_openstack_auth_url("ks.lab:5000/identity/v3/").map(|a| a.url),
        Ok("https://ks.lab:5000/identity".to_string())
    );
    assert!(is_forbidden_host_literal("metadata.google.internal"));
    assert!(get_catalog_url_refusal("not-url").is_some());
    assert!(get_catalog_url_refusal("http://x:80").is_some());
    assert!(get_catalog_url_refusal("ftp://x").is_some());
    assert!(get_catalog_url_refusal("https://u:p@x").is_some());
    assert!(get_catalog_url_refusal("https://169.254.169.254").is_some());

    let ck = get_openstack_check_key("my-check");
    assert!(is_openstack_check_key(&ck));
    let rid = build_openstack_check_run_id(1_700_000_000_000, "abcdef");
    let cname = build_openstack_check_name(&ck, &rid, "server")?;
    assert!(parse_openstack_check_name(&cname).is_some());
    assert!(build_openstack_check_name("bad", &rid, "server").is_err());
    assert!(!get_openstack_check_stamp(1_700_000_000_000).is_empty());
    assert_eq!(get_openstack_trace_headers("k", "t").len(), 2);
    assert!(read_openstack_trace_id("11111111-2222-3333-4444-555555555555").is_some());
    assert!(read_openstack_trace_id("bad").is_none());

    assert!(is_openstack_rbd_protocol(Some("ceph")));
    let rbd = parse_openstack_rbd_location(Some(
        "ceph:/etc/ceph/ceph.conf:11111111-2222-3333-4444-555555555555:cinder:volumes",
    ));
    assert!(rbd.is_some());
    assert!(parse_openstack_rbd_location(Some("bad:format")).is_none());
    assert!(parse_openstack_rbd_location(Some("ceph:conf:not-a-uuid:cinder:pool")).is_none());
    assert_eq!(
        get_openstack_short_host_name("cmp-01.example.com"),
        "cmp-01"
    );
    assert_eq!(get_openstack_short_host_name("10.0.0.5"), "10.0.0.5");
    assert_eq!(
        get_openstack_capacity_host_state(Some("up"), Some("disabled")),
        "disabled"
    );
    assert_eq!(
        get_openstack_capacity_host_state(Some("down"), Some("enabled")),
        "lost"
    );
    assert_eq!(
        get_openstack_capacity_host_state(Some("up"), Some("enabled")),
        "up"
    );
    let flv_req = get_openstack_flavor_request(
        Some(2.0),
        Some(1024.0),
        Some(10.0),
        Some(0.0),
        Some(0.0),
        &serde_json::Map::new(),
    );
    assert!(!to_openstack_resources_query(&flv_req.resources).is_empty());
    assert!(!get_openstack_candidates_query(&flv_req).is_empty());
    assert!(read_openstack_allocation_candidates(&serde_json::Map::new()).is_empty());
    assert!(!get_cloudkitty_periods(1_700_000_000_000).is_empty());
    assert!(add_cloudkitty_rows(&read_cloudkitty_summary(&serde_json::Map::new()).rows).is_empty());
    assert!(read_cloudkitty_report(&serde_json::Map::new())
        .rows
        .is_empty());

    // access_check helpers, collectors helpers, otlp helpers, poller state
    let b_multi = serde_json::from_value::<serde_json::Map<String, Value>>(
        json!({"items": [{"pid": "p1"}, {"pid": "p2"}]}),
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(
        classify_access_list(&b_multi, "items", "pid", Some("p1"), false).0,
        "ReadsEverything"
    );
    let b_other =
        serde_json::from_value::<serde_json::Map<String, Value>>(json!({"items": [{"pid": "p2"}]}))
            .map_err(|e| e.to_string())?;
    assert_eq!(
        classify_access_list(&b_other, "items", "pid", Some("p1"), false).0,
        "ReadsEverything"
    );
    let b_own =
        serde_json::from_value::<serde_json::Map<String, Value>>(json!({"items": [{"pid": "p1"}]}))
            .map_err(|e| e.to_string())?;
    assert_eq!(
        classify_access_list(&b_own, "items", "pid", Some("p1"), false).0,
        "OwnProjectOnly"
    );
    let b_empty = serde_json::from_value::<serde_json::Map<String, Value>>(json!({"items": []}))
        .map_err(|e| e.to_string())?;
    assert_eq!(
        classify_access_list(&b_empty, "items", "pid", Some("p1"), true).0,
        "ReadsEverything"
    );
    assert_eq!(
        classify_access_list(&b_empty, "items", "pid", Some("p1"), false).0,
        "OwnProjectOnly"
    );
    assert_eq!(
        classify_access_failure(&OpenStackTransportError::ConnectionRefused("x".into())).0,
        "Failing"
    );
    assert!(get_plain_http_message(&[OpenStackRefusedEndpoint {
        region_name: "R1".into(),
        service: OpenStackServiceType::Rating,
        url: "http://x".into(),
        is_plain_http: true
    }])
    .contains("plain HTTP"));
    let _ = get_openstack_access_level(&[]);

    assert_eq!(
        compare_microversions("2.87", "2.90"),
        std::cmp::Ordering::Less
    );
    assert_eq!(
        choose_compute_microversion(
            &serde_json::from_value(json!({"versions": [{"id": "v2.1", "version": "2.50"}]}))
                .unwrap_or_default()
        )
        .as_deref(),
        Some("2.50")
    );
    assert_eq!(
        choose_compute_microversion(
            &serde_json::from_value(
                json!({"versions": [{"id": "v2.1", "version": "2.95", "min_version": "2.90"}]})
            )
            .unwrap_or_default()
        )
        .as_deref(),
        Some("2.90")
    );
    assert!(!compute_microversion_headers(Some("2.87")).is_empty());
    assert_eq!(
        to_swift_account_url("https://s/v1/AUTH_p1", "p1", "p2").as_deref(),
        Some("https://s/v1/AUTH_p2")
    );
    assert_eq!(stable_cinder_service_uuid(Some("h"), Some("b")).len(), 36);
    let ps = OpenStackPollerState::new();
    let _ = ps.collector_deps(TrustedCas::default(), "1".to_string());
    let _ = ps.check_deps(TrustedCas::default());
    Ok(())
}

#[tokio::test]
async fn openstack_d1_covers_live_check_deps_all_api_services_credentials_and_lifecycle_failures(
) -> TestResult {
    // 1. OpenStackCheckDeps::live + Debug + ping_openstack_address edge cases
    let live_deps = OpenStackCheckDeps::live(
        Arc::new(OpenStackBackoffMemory::default()),
        TrustedCas::default(),
    );
    assert!(format!("{live_deps:?}").contains("OpenStackCheckDeps"));
    assert!(!(live_deps.random_hex)(8).is_empty());
    assert_eq!((live_deps.random_uuid)().len(), 36);
    assert!(!ping_openstack_address("not-an-ip".into(), 500).await);
    assert!(!ping_openstack_address("127.0.0.1".into(), 500).await);
    assert!(!ping_openstack_address("169.254.169.254".into(), 500).await);

    // 2. OpenStackCredential::from_job_json (nested password, unknown kind, flat legacy app-cred & password, Debug redaction)
    let cred_pw = OpenStackCredential::from_job_json(&json!({
        "credential": {
            "kind": "password",
            "username": "ops",
            "password": "secret-pw-value",
            "userDomainName": "Corp",
            "projectName": "prod",
            "projectDomainName": "Corp"
        }
    }))
    .ok_or("expected nested password cred")?;
    assert!(!format!("{cred_pw:?}").contains("secret-pw-value"));
    assert!(OpenStackCredential::from_job_json(&json!({"credential": {"kind": "password", "username": "", "password": "p", "projectName": "x"}})).is_none());
    assert!(
        OpenStackCredential::from_job_json(&json!({"credential": {"kind": "other"}})).is_none()
    );

    let cred_flat_ac = OpenStackCredential::from_job_json(&json!({
        "credentialKind": "applicationCredential",
        "applicationCredentialId": "ac-1",
        "credentialSecret": "sec-1"
    }))
    .ok_or("expected flat ac")?;
    assert!(!format!("{cred_flat_ac:?}").contains("sec-1"));
    assert!(OpenStackCredential::from_job_json(
        &json!({"credentialKind": "applicationCredential", "credentialSecret": ""})
    )
    .is_none());

    let cred_flat_pw = OpenStackCredential::from_job_json(&json!({
        "credentialKind": "password",
        "keystoneUsername": "u1",
        "lifecycleProjectName": "p1",
        "credentialSecret": "sec-pw",
        "userDomainName": "DomA",
        "credentialProjectDomainName": "DomB"
    }))
    .ok_or("expected flat pw")?;
    assert!(!format!("{cred_flat_pw:?}").contains("sec-pw"));
    assert!(OpenStackCredential::from_job_json(
        &json!({"credentialKind": "password", "keystoneUsername": "u1", "credentialSecret": "s"})
    )
    .is_none());
    assert!(OpenStackCredential::from_job_json(
        &json!({"credentialKind": "mystery", "credentialSecret": "s"})
    )
    .is_none());

    let clock = FakeClock::new(1_700_000_000_000);
    let mk_deps = |tr: Arc<dyn OpenStackTransport>| OpenStackCheckDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })),
        create_transport: Arc::new(move |_, _, _| Arc::clone(&tr)),
        clock: clock.clone(),
        ping: Arc::new(|_, _| Box::pin(async { false })),
        random_hex: Arc::new(|_| "deadbe".to_string()),
        random_uuid: Arc::new(|| "11111111-2222-3333-4444-555555555555".to_string()),
        backoff: Arc::new(OpenStackBackoffMemory::default()),
        user_agent: "test".to_string(),
        report_retry_delay: Duration::ZERO,
    };

    // 3. OpenStack API check covering ALL 17 OpenStackServiceType variants + "alarming" + unknown catalog type + transport/API errors
    #[derive(Debug)]
    struct AllServicesTransport;
    #[async_trait]
    impl OpenStackTransport for AllServicesTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            if req.url.contains("/auth/tokens") {
                let catalog = json!([
                    {"type": "identity", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/identity/v3"}]},
                    {"type": "compute", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/compute/v2.1"}]},
                    {"type": "network", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/network"}]},
                    {"type": "volumev3", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/volume/v3"}]},
                    {"type": "image", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/image/v2"}]},
                    {"type": "placement", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/placement"}]},
                    {"type": "orchestration", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/heat/v1"}]},
                    {"type": "container-infra", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/magnum/v1"}]},
                    {"type": "baremetal", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/ironic"}]},
                    {"type": "sharev2", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/manila/v2"}]},
                    {"type": "database", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/trove/v1"}]},
                    {"type": "load-balancer", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/octavia"}]},
                    {"type": "key-manager", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/barbican"}]},
                    {"type": "object-store", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/swift/v1/AUTH_p1"}]},
                    {"type": "metric", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/gnocchi"}]},
                    {"type": "dns", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/designate"}]},
                    {"type": "rating", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/cloudkitty"}]},
                    {"type": "alarming", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/aodh"}]},
                    {"type": "workflowv2", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/mistral"}]}
                ]);
                let body = json!({
                    "token": {
                        "expires_at": "2099-01-01T00:00:00Z",
                        "project": {"id": "p1", "name": "demo"},
                        "roles": [{"name": "member"}],
                        "catalog": catalog
                    }
                })
                .to_string();
                let mut headers = BTreeMap::new();
                headers.insert("x-subject-token".to_string(), vec!["tok-all".to_string()]);
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers,
                    body,
                });
            }
            if req.url.contains("/aodh") {
                return Err(OpenStackTransportError::BudgetExceeded(
                    "aodh timed out".into(),
                ));
            }
            if req.url.contains("/cloudkitty") {
                return Ok(OpenStackHttpResponse {
                    status: 503,
                    headers: BTreeMap::new(),
                    body: json!({"error": {"message": "rating busy"}}).to_string(),
                });
            }
            Ok(OpenStackHttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: json!({}).to_string(),
            })
        }
    }

    let api_deps = mk_deps(Arc::new(AllServicesTransport));
    let api_job = OpenStackApiCheckJob {
        open_stack_cloud_check_id: "chk-all".into(),
        open_stack_cloud_id: "c-all".into(),
        cloud_name: "All Services".into(),
        auth_url: "https://os.test/identity/v3".into(),
        endpoint_interface: "public".into(),
        credential: OpenStackCredential::ApplicationCredential {
            id: "ac".into(),
            secret: "sec".into(),
        },
        trusted_certificate_fingerprints: Vec::new(),
        regions: Vec::new(),
        settings_version: 1,
        interval_in_minutes: 5,
    };
    let api_res = run_openstack_api_check(&api_job, &api_deps).await;
    assert_eq!(api_res.token.status, "Passed");
    assert!(api_res.services.len() >= 18);

    // 4. Lifecycle failure + cleanup paths:
    // (a) Empty catalog regions -> failed_login
    #[derive(Debug)]
    struct EmptyRegionsTransport;
    #[async_trait]
    impl OpenStackTransport for EmptyRegionsTransport {
        async fn send(
            &self,
            _req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            let mut headers = BTreeMap::new();
            headers.insert("x-subject-token".to_string(), vec!["tok-empty".to_string()]);
            Ok(OpenStackHttpResponse {
                status: 201,
                headers,
                body: json!({
                    "token": {
                        "expires_at": "2099-01-01T00:00:00Z",
                        "project": {"id": "p1", "name": "demo"},
                        "roles": [{"name": "member"}],
                        "catalog": []
                    }
                })
                .to_string(),
            })
        }
    }
    let empty_deps = mk_deps(Arc::new(EmptyRegionsTransport));
    let lc_base_job = OpenStackLifecycleCheckJob {
        open_stack_cloud_check_id: "chk-lc-fail".into(),
        open_stack_cloud_id: "c-lc".into(),
        cloud_name: "LC Fail".into(),
        auth_url: "https://os.test/identity/v3".into(),
        endpoint_interface: "public".into(),
        credential: OpenStackCredential::ApplicationCredential {
            id: "ac".into(),
            secret: "sec".into(),
        },
        trusted_certificate_fingerprints: Vec::new(),
        regions: Vec::new(),
        settings_version: 1,
        interval_in_minutes: 10,
        check_key: "ab12cd34ef56".into(),
        expected_project_name: "demo".into(),
        pinned_project_id: None,
        os_profiler_key: Some("prof-secret".into()),
        is_sweep_only: false,
        options: OpenStackLifecycleCheckOptions {
            image: Some("cirros".into()),
            flavor: Some("m1.tiny".into()),
            network: Some("net-dup".into()),
            is_floating_ip_enabled: true,
            floating_ip_network: Some("ext".into()),
            is_volume_enabled: true,
            volume_size_in_gib: Some(1),
            volume_type: None,
        },
    };
    let empty_runs = run_openstack_lifecycle_check(&lc_base_job, &empty_deps).await;
    assert_eq!(empty_runs.len(), 1);
    assert_eq!(empty_runs[0].status, "Failed");

    // (b) Server boots into ERROR with Nova fault, volume hits error_deleting with Cinder message,
    //     security group delete returns 409 once then 204, AND check_nothing_is_left sweeps a leftover!
    #[derive(Debug)]
    struct LifecycleFailureTransport {
        sg_del_calls: AtomicUsize,
        srv_polls: AtomicUsize,
        vol_del_polls: AtomicUsize,
        leftover_deleted: AtomicBool,
    }
    #[async_trait]
    impl OpenStackTransport for LifecycleFailureTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            let ok = |v: Value| {
                Ok(OpenStackHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: v.to_string(),
                })
            };
            if req.url.contains("/auth/tokens") {
                if req.method == "DELETE" {
                    return Ok(OpenStackHttpResponse {
                        status: 204,
                        headers: BTreeMap::new(),
                        body: String::new(),
                    });
                }
                let mut headers = BTreeMap::new();
                headers.insert("x-subject-token".to_string(), vec!["tok-lc".to_string()]);
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers,
                    body: json!({
                        "token": {
                            "expires_at": "2099-01-01T00:00:00Z",
                            "project": {"id": "p1", "name": "demo"},
                            "roles": [{"name": "member"}],
                            "catalog": [
                                {"type": "identity", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/identity/v3"}]},
                                {"type": "compute", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/compute/v2.1"}]},
                                {"type": "network", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/network"}]},
                                {"type": "volumev3", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/volume/v3"}]},
                                {"type": "image", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/image/v2"}]}
                            ]
                        }
                    })
                    .to_string(),
                });
            }
            if req.url.contains("all_tenants")
                || req.url.contains("/os-hypervisors")
                || req.url.contains("/os-services")
            {
                return Ok(OpenStackHttpResponse {
                    status: 403,
                    headers: BTreeMap::new(),
                    body: json!({"forbidden": {"message": "no"}}).to_string(),
                });
            }
            if req.method == "GET" && req.url.contains("/images") {
                return ok(
                    json!({"images": [{"id": "img-1", "name": "cirros-0.6", "status": "active", "size": 1024}]}),
                );
            }
            if req.method == "GET" && req.url.contains("/flavors") {
                return ok(
                    json!({"flavors": [{"id": "flv-1", "name": "m1.tiny", "ram": 128, "vcpus": 1, "disk": 1}]}),
                );
            }
            if req.method == "GET" && req.url.contains("/v2.0/networks") {
                return ok(json!({"networks": [
                    {"id": "net-1", "name": "priv", "router:external": false, "status": "ACTIVE", "tenant_id": "p1", "subnets": ["sub-1"]},
                    {"id": "net-ext", "name": "ext", "router:external": true, "status": "ACTIVE"}
                ]}));
            }
            if req.method == "GET" && req.url.contains("/v2.0/security-groups") {
                return ok(json!({"security_groups": []}));
            }
            if req.method == "POST" && req.url.ends_with("/v2.0/security-groups") {
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers: BTreeMap::new(),
                    body: json!({"security_group": {"id": "sg-1", "name": "ou-chk"}}).to_string(),
                });
            }
            if req.method == "POST" && req.url.contains("/v2.0/security-group-rules") {
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers: BTreeMap::new(),
                    body: json!({"security_group_rule": {"id": "sgr-1"}}).to_string(),
                });
            }
            if req.method == "DELETE" && req.url.contains("/v2.0/security-groups/sg-1") {
                if self.sg_del_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Ok(OpenStackHttpResponse {
                        status: 409,
                        headers: BTreeMap::new(),
                        body: json!({"NeutronError": {"message": "in use"}}).to_string(),
                    });
                }
                return Ok(OpenStackHttpResponse {
                    status: 204,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.method == "GET" && req.url.contains("/v2.0/floatingips") {
                return ok(json!({"floatingips": []}));
            }
            if req.method == "POST" && req.url.contains("/v2.0/floatingips") {
                return Ok(OpenStackHttpResponse { status: 201, headers: BTreeMap::new(), body: json!({"floatingip": {"id": "fip-1", "floating_ip_address": "203.0.113.10"}}).to_string() });
            }
            if req.method == "DELETE" && req.url.contains("/v2.0/floatingips/") {
                return Ok(OpenStackHttpResponse {
                    status: 204,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.method == "GET" && req.url.contains("/servers/detail") {
                if !self.leftover_deleted.load(Ordering::SeqCst)
                    && self.srv_polls.load(Ordering::SeqCst) > 0
                {
                    return ok(json!({"servers": [{
                        "id": "srv-leftover",
                        "name": "oneuptime-check-ab12cd34ef56-20231114221320-deadbe-server",
                        "tenant_id": "p1",
                        "status": "ACTIVE"
                    }]}));
                }
                return ok(json!({"servers": []}));
            }
            if req.method == "POST" && req.url.ends_with("/servers") {
                return Ok(OpenStackHttpResponse {
                    status: 202,
                    headers: BTreeMap::new(),
                    body: json!({"server": {"id": "srv-1"}}).to_string(),
                });
            }
            if req.method == "GET" && req.url.contains("/servers/srv-1") {
                let n = self.srv_polls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return ok(
                        json!({"server": {"id": "srv-1", "status": "BUILD", "OS-EXT-STS:task_state": "spawning"}}),
                    );
                }
                if n == 1 {
                    return ok(
                        json!({"server": {"id": "srv-1", "status": "ERROR", "fault": {"code": 500, "message": "No valid host was found"}}}),
                    );
                }
                if n == 2 {
                    return ok(
                        json!({"server": {"id": "srv-1", "status": "DELETING", "OS-EXT-STS:task_state": "deleting"}}),
                    );
                }
                return Ok(OpenStackHttpResponse {
                    status: 404,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.method == "DELETE" && req.url.contains("/servers/") {
                if req.url.contains("srv-leftover") {
                    self.leftover_deleted.store(true, Ordering::SeqCst);
                }
                return Ok(OpenStackHttpResponse {
                    status: 204,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.method == "GET" && req.url.contains("/volumes/detail") {
                return ok(json!({"volumes": []}));
            }
            if req.method == "POST" && req.url.ends_with("/volumes") {
                return Ok(OpenStackHttpResponse {
                    status: 202,
                    headers: BTreeMap::new(),
                    body: json!({"volume": {"id": "vol-1"}}).to_string(),
                });
            }
            if req.method == "GET" && req.url.contains("/volumes/vol-1") {
                let n = self.vol_del_polls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return ok(json!({"volume": {"id": "vol-1", "status": "error_deleting"}}));
                }
                return Ok(OpenStackHttpResponse {
                    status: 404,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.method == "GET" && req.url.contains("/messages") {
                return ok(json!({"messages": [{"user_message": "volume busy in backend"}]}));
            }
            if req.method == "DELETE" && req.url.contains("/volumes/") {
                return Ok(OpenStackHttpResponse {
                    status: 202,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            ok(json!({}))
        }
    }

    let fail_tr = Arc::new(LifecycleFailureTransport {
        sg_del_calls: AtomicUsize::new(0),
        srv_polls: AtomicUsize::new(0),
        vol_del_polls: AtomicUsize::new(0),
        leftover_deleted: AtomicBool::new(false),
    });
    let fail_deps = mk_deps(fail_tr);
    let lc_err_job = OpenStackLifecycleCheckJob {
        pinned_project_id: Some("p1".into()),
        options: OpenStackLifecycleCheckOptions {
            image: None,
            flavor: None,
            network: None,
            is_floating_ip_enabled: true,
            floating_ip_network: Some("ext".into()),
            is_volume_enabled: true,
            volume_size_in_gib: Some(1),
            volume_type: None,
        },
        ..lc_base_job.clone()
    };
    let err_runs = run_openstack_lifecycle_check(&lc_err_job, &fail_deps).await;
    assert_eq!(err_runs.len(), 1);
    assert_eq!(err_runs[0].status, "Failed", "err_run={:?}", err_runs[0]);
    assert_eq!(err_runs[0].failed_step.as_deref(), Some("server_active"));

    // Regression test: an unstepped Fault (e.g. invalid check_key failing name_of()) MUST fail
    // the lifecycle run rather than silently reporting "Succeeded".
    let bad_key_job = OpenStackLifecycleCheckJob {
        check_key: "short".into(),
        ..lc_err_job.clone()
    };
    let bad_key_runs = run_openstack_lifecycle_check(&bad_key_job, &fail_deps).await;
    assert_eq!(bad_key_runs[0].status, "Failed");
    assert_eq!(bad_key_runs[0].failed_step.as_deref(), Some("prepare"));

    // Ambiguous network name lookup in prepare step
    #[derive(Debug)]
    struct AmbiguousNetTransport;
    #[async_trait]
    impl OpenStackTransport for AmbiguousNetTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            let ok = |v: Value| {
                Ok(OpenStackHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: v.to_string(),
                })
            };
            if req.url.contains("/auth/tokens") {
                let mut headers = BTreeMap::new();
                headers.insert("x-subject-token".to_string(), vec!["tok-amb".to_string()]);
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers,
                    body: json!({
                        "token": {
                            "expires_at": "2099-01-01T00:00:00Z",
                            "project": {"id": "p1", "name": "demo"},
                            "roles": [{"name": "member"}],
                            "catalog": [
                                {"type": "identity", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/identity/v3"}]},
                                {"type": "compute", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/compute/v2.1"}]},
                                {"type": "network", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/network"}]},
                                {"type": "image", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/image/v2"}]}
                            ]
                        }
                    }).to_string(),
                });
            }
            if req.url.contains("all_tenants")
                || req.url.contains("/os-hypervisors")
                || req.url.contains("/os-services")
            {
                return Ok(OpenStackHttpResponse {
                    status: 403,
                    headers: BTreeMap::new(),
                    body: "{}".into(),
                });
            }
            if req.url.contains("/images") {
                return ok(
                    json!({"images": [{"id": "img-1", "name": "cirros", "status": "active", "size": 100}]}),
                );
            }
            if req.url.contains("/flavors") {
                return ok(
                    json!({"flavors": [{"id": "flv-1", "name": "m1.tiny", "ram": 128, "vcpus": 1, "disk": 1}]}),
                );
            }
            if req.url.contains("/v2.0/networks") {
                return ok(json!({"networks": [
                    {"id": "n1", "name": "net-dup", "router:external": false, "status": "ACTIVE", "subnets": ["s1"]},
                    {"id": "n2", "name": "net-dup", "router:external": false, "status": "ACTIVE", "subnets": ["s2"]}
                ]}));
            }
            ok(json!({"servers": [], "volumes": [], "security_groups": [], "floatingips": []}))
        }
    }
    let amb_deps = mk_deps(Arc::new(AmbiguousNetTransport));
    let amb_runs = run_openstack_lifecycle_check(&lc_base_job, &amb_deps).await;
    assert_eq!(amb_runs[0].status, "Failed");
    assert_eq!(amb_runs[0].failed_step.as_deref(), Some("prepare"));

    // CheckResourceKind + OpenStackOwnedResource::from_row edge cases
    assert_eq!(CheckResourceKind::Server.as_str(), "server");
    assert_eq!(CheckResourceKind::Volume.as_str(), "volume");
    assert_eq!(CheckResourceKind::FloatingIp.as_str(), "floating_ip");
    assert_eq!(CheckResourceKind::SecurityGroup.as_str(), "security_group");
    assert!(OpenStackOwnedResource::from_row(
        CheckResourceKind::FloatingIp,
        &json!({"id": "f1", "description": "oneuptime-check-ab12cd34ef56-20231114221320-deadbe-fip", "tenant_id": "other-proj"}),
        "ab12cd34ef56",
        "p1",
        1_700_000_000_000,
    ).is_none());
    assert!(OpenStackOwnedResource::from_row(
        CheckResourceKind::FloatingIp,
        &json!({"id": "f1", "description": "oneuptime-check-ab12cd34ef56-20231114221320-deadbe-fip", "tenant_id": "p1"}),
        "ab12cd34ef56",
        "p1",
        1_700_000_000_000,
    ).is_some());
    assert!(format!("{lc_base_job:?}").contains("OpenStackLifecycleCheckJob"));

    Ok(())
}

#[tokio::test]
async fn openstack_b7_covers_client_retries_pagination_errors_and_collection_backoff() -> TestResult
{
    // 1. OpenStackServiceClient: 401 renew success, 401 renew fail -> Refused, 403/409/404, 429 retry + exhausted,
    //    Offset max-pages overflow, Marker missing id & stuck marker, missing key array!
    #[derive(Debug)]
    struct ClientEdgeTransport {
        mode: Arc<Mutex<String>>,
        calls: AtomicUsize,
    }
    #[async_trait]
    impl OpenStackTransport for ClientEdgeTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let m = self.mode.lock().clone();
            let mk = |status: u16, body: Value| OpenStackHttpResponse {
                status,
                headers: BTreeMap::new(),
                body: body.to_string(),
            };
            match m.as_str() {
                "401_then_ok" if n == 0 => Ok(mk(401, json!({"error": {"message": "expired"}}))),
                "401_then_ok" => Ok(mk(200, json!({"items": [{"id": "1"}]}))),
                "always_401" => Ok(mk(401, json!({"error": {"message": "still denied"}}))),
                "403" => Ok(mk(403, json!({"error": {"message": "forbidden"}}))),
                "409" => Ok(mk(409, json!({"error": {"message": "conflict"}}))),
                "404" => Ok(mk(404, json!({"error": {"message": "gone"}}))),
                "429" => {
                    let mut h = BTreeMap::new();
                    h.insert("retry-after".to_string(), vec!["1".to_string()]);
                    Ok(OpenStackHttpResponse {
                        status: 429,
                        headers: h,
                        body: json!({"error": {"message": "slow down"}}).to_string(),
                    })
                }
                "500" => Ok(mk(500, json!({"error": {"message": "internal"}}))),
                "missing_key" => Ok(mk(200, json!({"wrong": []}))),
                "offset_loop" => Ok(mk(
                    200,
                    json!({"items": [{"id": "a"}], "items_links": [{"rel": "next", "href": "https://x/next"}]}),
                )),
                "marker_missing_id" => Ok(mk(
                    200,
                    json!({"items": [{"name": "no-id"}], "items_links": [{"rel": "next", "href": "https://x/next"}]}),
                )),
                "marker_stuck" => Ok(mk(
                    200,
                    json!({"items": [{"id": "same"}], "items_links": [{"rel": "next", "href": "https://x/next"}]}),
                )),
                _ => {
                    if req.url.contains("/auth/tokens") {
                        let mut h = BTreeMap::new();
                        h.insert("x-subject-token".to_string(), vec!["tok-c".to_string()]);
                        return Ok(OpenStackHttpResponse {
                            status: 201,
                            headers: h,
                            body: json!({
                                "token": {
                                    "expires_at": "2099-01-01T00:00:00Z",
                                    "project": {"id": "p1", "name": "demo"},
                                    "roles": [{"name": "reader"}],
                                    "catalog": [
                                        {"type": "identity", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/identity/v3"}]},
                                        {"type": "compute", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/compute/v2.1"}]}
                                    ]
                                }
                            }).to_string(),
                        });
                    }
                    if req.url.contains("/compute") {
                        return Ok(mk(503, json!({"error": {"message": "nova down"}})));
                    }
                    Ok(mk(
                        200,
                        json!({"projects": [], "domains": [], "services": [], "endpoints": []}),
                    ))
                }
            }
        }
    }

    let mode = Arc::new(Mutex::new("401_then_ok".to_string()));
    let tr = Arc::new(ClientEdgeTransport {
        mode: Arc::clone(&mode),
        calls: AtomicUsize::new(0),
    });
    let clock = FakeClock::new(1_700_000_000_000);
    let tok = OpenStackToken {
        id: "t1".into(),
        expires_at: Some(4_000_000_000_000),
        project_id: Some("p1".into()),
        project_name: Some("demo".into()),
        role_names: vec!["reader".into()],
        is_admin_project: false,
        is_unrestricted: false,
        has_access_rules: false,
        catalog: Vec::new(),
    };
    let tok_dbg = format!("{tok:?}");
    assert!(tok_dbg.contains("[REDACTED]") && !tok_dbg.contains("t1"));
    let tok_renew = tok.clone();
    let renew_ok = Arc::new(AtomicBool::new(true));
    let rok_c = Arc::clone(&renew_ok);
    let session = Arc::new(OpenStackKeystoneSession::new(
        tok,
        false,
        HashSet::new(),
        Arc::new(move || {
            let t = tok_renew.clone();
            let ok = rok_c.load(Ordering::SeqCst);
            Box::pin(async move {
                if ok {
                    Ok(OpenStackToken {
                        id: "t2".into(),
                        ..t
                    })
                } else {
                    Err(OpenStackTransportError::ConnectionRefused(
                        "renew denied".into(),
                    ))
                }
            })
        }),
    ));
    let mk_client = || {
        OpenStackServiceClient::new(OpenStackServiceClientOptions {
            service: OpenStackServiceType::Compute,
            region_name: "R1".into(),
            base_url: "https://os.test/compute/v2.1".into(),
            transport: tr.clone(),
            clock: clock.clone(),
            deadline_at: clock.now_ms() + 120_000,
            session: Arc::clone(&session),
            user_agent: "test".into(),
            request_timeout_in_ms: Some(5_000),
            headers: BTreeMap::new(),
            page_size: Some(2),
            usual_answer_in_ms: None,
        })
    };

    // 401 -> renew succeeds -> retry succeeds!
    let ok_ans = mk_client()
        .list(OpenStackListOptions {
            read: "servers".into(),
            path: "/servers".into(),
            key: "items".into(),
            paging: OpenStackPaging::None,
            query: Vec::new(),
            id_field: None,
            url: None,
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(ok_ans.items.len(), 1);

    // 401 with failing renew -> Refused
    renew_ok.store(false, Ordering::SeqCst);
    for (m, expected_kind) in [
        ("always_401", OpenStackApiErrorKind::Refused),
        ("403", OpenStackApiErrorKind::Refused),
        ("409", OpenStackApiErrorKind::Refused),
        ("404", OpenStackApiErrorKind::Absent),
        ("429", OpenStackApiErrorKind::Overloaded),
        ("500", OpenStackApiErrorKind::Failing),
        ("missing_key", OpenStackApiErrorKind::Malformed),
    ] {
        *mode.lock() = m.to_string();
        tr.calls.store(0, Ordering::SeqCst);
        let err = mk_client()
            .list(OpenStackListOptions {
                read: "servers".into(),
                path: "/servers".into(),
                key: "items".into(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
            .await
            .err()
            .ok_or("expected error")?;
        assert!(
            matches!(err, OpenStackTransportError::Api { kind, .. } if kind == expected_kind),
            "mode={m} err={err:?}"
        );
    }

    // Offset max pages + Marker missing id + Marker stuck
    for (m, paging) in [
        ("offset_loop", OpenStackPaging::Offset),
        ("marker_missing_id", OpenStackPaging::Links),
        ("marker_stuck", OpenStackPaging::Links),
    ] {
        *mode.lock() = m.to_string();
        tr.calls.store(0, Ordering::SeqCst);
        let err = mk_client()
            .list(OpenStackListOptions {
                read: "servers".into(),
                path: "/servers".into(),
                key: "items".into(),
                paging,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
            .await
            .err()
            .ok_or("expected paging error")?;
        assert!(matches!(
            err,
            OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Malformed,
                ..
            }
        ));
    }

    // 2. collect_openstack backoff recording on run 1 (Compute 503 -> must_back_off) & BackingOff skip on run 2!
    *mode.lock() = "collect".to_string();
    let memory = Arc::new(OpenStackCollectorMemory::default());
    let c_deps = OpenStackCollectorDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })),
        create_transport: Arc::new(move |_, _| tr.clone()),
        clock: clock.clone(),
        memory: Arc::clone(&memory),
        scope_version: "18.8.0".into(),
        max_payload_bytes: None,
        collection_timeout_in_ms: Some(60_000),
        test_timeout_in_ms: Some(60_000),
        request_timeout_in_ms: Some(5_000),
        page_size: Some(50),
        summary_mode_instance_limit: None,
        rolling_bytes_per_collection: None,
    };
    let c_job = OpenStackCollectionJob {
        open_stack_cloud_id: "c-bo".into(),
        cloud_name: "BackoffCloud".into(),
        auth_url: "https://os.test/identity/v3".into(),
        regions: vec!["R1".into()],
        endpoint_interface: "public".into(),
        trusted_certificate_fingerprints: Vec::new(),
        settings_version: 1,
        collection_interval_in_minutes: 5,
        credential: OpenStackCredential::ApplicationCredential {
            id: "ac-bo".into(),
            secret: "sec-bo".into(),
        },
        options: OpenStackCollectionOptions::default(),
    };
    let r1 = collect_openstack(&c_job, &c_deps).await;
    let r1_compute = r1.summary.as_ref().and_then(|s| {
        s.services
            .iter()
            .find(|sv| sv.service == OpenStackServiceType::Compute)
    });
    assert!(r1_compute.is_some_and(|sv| sv.backing_off_until.is_some()));

    // Second immediate run hits the BackingOff path + updates Identity usual-answer EWMA!
    clock.advance(5_000);
    let r2 = collect_openstack(&c_job, &c_deps).await;
    let r2_compute = r2.summary.as_ref().and_then(|s| {
        s.services
            .iter()
            .find(|sv| sv.service == OpenStackServiceType::Compute)
    });
    assert_eq!(r2_compute.map(|sv| sv.outcome.as_str()), Some("BackingOff"));

    // 3. Janitor sweep covering owned volumes attached to a stranger server, in-use -> available -> deleted,
    //    404 disappeared during poll, delete failure error, and near-expiry token renewal during write!
    #[derive(Debug)]
    struct JanitorVolTransport {
        vol2_polls: AtomicUsize,
    }
    #[async_trait]
    impl OpenStackTransport for JanitorVolTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            let ok = |v: Value| {
                Ok(OpenStackHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: v.to_string(),
                })
            };
            if req.url.contains("/auth/tokens") {
                if req.method == "DELETE" {
                    return Ok(OpenStackHttpResponse {
                        status: 204,
                        headers: BTreeMap::new(),
                        body: String::new(),
                    });
                }
                let mut h = BTreeMap::new();
                h.insert("x-subject-token".to_string(), vec!["tok-jan".to_string()]);
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers: h,
                    body: json!({
                        "token": {
                            "expires_at": "2023-11-14T22:13:30Z", // near-expiry -> triggers token_for_write renew!
                            "project": {"id": "p1", "name": "demo"},
                            "roles": [{"name": "member"}],
                            "catalog": [
                                {"type": "identity", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/identity/v3"}]},
                                {"type": "compute", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/compute/v2.1"}]},
                                {"type": "network", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/network"}]},
                                {"type": "volumev3", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/volume/v3"}]}
                            ]
                        }
                    }).to_string(),
                });
            }
            if req.url.contains("all_tenants")
                || req.url.contains("/os-hypervisors")
                || req.url.contains("/os-services")
            {
                return Ok(OpenStackHttpResponse {
                    status: 403,
                    headers: BTreeMap::new(),
                    body: "{}".into(),
                });
            }
            if req.method == "GET" && req.url.contains("/volumes/detail") {
                return ok(json!({"volumes": [
                    {
                        "id": "v-stranger",
                        "name": "oneuptime-check-ab12cd34ef56-20231114000000-aaaaaa-volume",
                        "os-vol-tenant-attr:tenant_id": "p1",
                        "status": "in-use",
                        "attachments": [{"server_id": "unowned-srv"}]
                    },
                    {
                        "id": "v-inuse",
                        "name": "oneuptime-check-ab12cd34ef56-20231114000000-bbbbbb-volume",
                        "os-vol-tenant-attr:tenant_id": "p1",
                        "status": "in-use",
                        "attachments": []
                    },
                    {
                        "id": "v-gone",
                        "name": "oneuptime-check-ab12cd34ef56-20231114000000-cccccc-volume",
                        "os-vol-tenant-attr:tenant_id": "p1",
                        "status": "in-use",
                        "attachments": []
                    },
                    {
                        "id": "v-delerr",
                        "name": "oneuptime-check-ab12cd34ef56-20231114000000-dddddd-volume",
                        "os-vol-tenant-attr:tenant_id": "p1",
                        "status": "available",
                        "attachments": []
                    }
                ]}));
            }
            if req.method == "GET" && req.url.contains("/volumes/v-inuse") {
                if self.vol2_polls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return ok(json!({"volume": {"id": "v-inuse", "status": "detaching"}}));
                }
                return ok(json!({"volume": {"id": "v-inuse", "status": "available"}}));
            }
            if req.method == "GET" && req.url.contains("/volumes/v-gone") {
                return Ok(OpenStackHttpResponse {
                    status: 404,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.method == "DELETE" && req.url.contains("/volumes/v-inuse") {
                return Ok(OpenStackHttpResponse {
                    status: 202,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.method == "DELETE" && req.url.contains("/volumes/v-delerr") {
                return Ok(OpenStackHttpResponse {
                    status: 500,
                    headers: BTreeMap::new(),
                    body: json!({"error": {"message": "cannot delete"}}).to_string(),
                });
            }
            ok(json!({"servers": [], "security_groups": [], "floatingips": []}))
        }
    }
    let jan_clock = FakeClock::new(1_700_000_000_000);
    let jan_tr = Arc::new(JanitorVolTransport {
        vol2_polls: AtomicUsize::new(0),
    });
    let jan_deps = OpenStackCheckDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })),
        create_transport: Arc::new(move |_, _, _| jan_tr.clone()),
        clock: jan_clock,
        ping: Arc::new(|_, _| Box::pin(async { false })),
        random_hex: Arc::new(|_| "123456".to_string()),
        random_uuid: Arc::new(|| "11111111-2222-3333-4444-555555555555".to_string()),
        backoff: Arc::new(OpenStackBackoffMemory::default()),
        user_agent: "test".into(),
        report_retry_delay: Duration::ZERO,
    };
    let jan_job = OpenStackLifecycleCheckJob {
        open_stack_cloud_check_id: "chk-jan".into(),
        open_stack_cloud_id: "c-jan".into(),
        cloud_name: "JanCloud".into(),
        auth_url: "https://os.test/identity/v3".into(),
        endpoint_interface: "public".into(),
        credential: OpenStackCredential::ApplicationCredential {
            id: "ac".into(),
            secret: "sec".into(),
        },
        trusted_certificate_fingerprints: Vec::new(),
        regions: vec!["R1".into()],
        settings_version: 1,
        interval_in_minutes: 5,
        check_key: "ab12cd34ef56".into(),
        expected_project_name: "demo".into(),
        pinned_project_id: Some("p1".into()),
        os_profiler_key: None,
        is_sweep_only: true,
        options: OpenStackLifecycleCheckOptions::default(),
    };
    let jan_runs = run_openstack_lifecycle_check(&jan_job, &jan_deps).await;
    assert_eq!(jan_runs.len(), 1);
    assert_eq!(jan_runs[0].status, "Swept");
    let jr = jan_runs[0]
        .janitor
        .as_ref()
        .ok_or("expected janitor result")?;
    assert!(jr.errors.iter().any(|e| e.contains("unowned-srv")));
    assert!(jr.errors.iter().any(|e| e.contains("Could not delete")));
    assert_eq!(jr.removed.len(), 2); // v-inuse + v-gone

    // 4. OpenStackRollingSend first-seen / held-back / changed / due-advance + classify_access_failure all arms!
    let mut rolling_state = OpenStackRollingState::default();
    start_openstack_rolling_cycle(&mut rolling_state, 1_000, 3, 60_000);
    {
        let mut gate = OpenStackRollingSend::new(&mut rolling_state, 1_000, HashSet::new());
        let first = gate.should_send("openstack_nova_server_status", &[("id", "s1")], Some(0.0));
        // Second call with same value before due -> held back
        let second = gate.should_send("openstack_nova_server_status", &[("id", "s1")], Some(0.0));
        assert!(!second || first);
        // Changed value before due -> sent
        assert!(gate.should_send("openstack_nova_server_status", &[("id", "s1")], Some(4.0)));
    }
    // Advance clock past due_at -> sent again and due_at advances!
    {
        let mut gate2 = OpenStackRollingSend::new(&mut rolling_state, 500_000, HashSet::new());
        assert!(gate2.should_send("openstack_nova_server_status", &[("id", "s1")], Some(4.0)));
    }
    stop_openstack_rolling_cycle(&mut rolling_state, 500_000, 60_000);

    assert_eq!(
        classify_access_failure(&OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Refused,
            status: 403,
            url: "https://x".into(),
            message: "no".into(),
        })
        .0,
        "Refused"
    );
    assert_eq!(
        classify_access_failure(&OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Absent,
            status: 404,
            url: "https://x".into(),
            message: "gone".into(),
        })
        .0,
        "NotDeployed"
    );
    assert_eq!(
        classify_access_failure(&OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Failing,
            status: 500,
            url: "https://x".into(),
            message: "err".into(),
        })
        .0,
        "Failing"
    );

    // 5. Lifecycle volume-attach failure calling get_attach_action_message!
    #[derive(Debug)]
    struct AttachFailTransport;
    #[async_trait]
    impl OpenStackTransport for AttachFailTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            let ok = |v: Value| {
                Ok(OpenStackHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: v.to_string(),
                })
            };
            if req.url.contains("/auth/tokens") {
                if req.method == "DELETE" {
                    return Ok(OpenStackHttpResponse {
                        status: 204,
                        headers: BTreeMap::new(),
                        body: String::new(),
                    });
                }
                let mut h = BTreeMap::new();
                h.insert("x-subject-token".to_string(), vec!["tok-att".to_string()]);
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers: h,
                    body: json!({
                        "token": {
                            "expires_at": "2099-01-01T00:00:00Z",
                            "project": {"id": "p1", "name": "demo"},
                            "roles": [{"name": "member"}],
                            "catalog": [
                                {"type": "identity", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/identity/v3"}]},
                                {"type": "compute", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/compute/v2.1"}]},
                                {"type": "network", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/network"}]},
                                {"type": "volumev3", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/volume/v3"}]},
                                {"type": "image", "endpoints": [{"region_id": "R1", "interface": "public", "url": "https://os.test/image/v2"}]}
                            ]
                        }
                    }).to_string(),
                });
            }
            if req.url.contains("all_tenants")
                || req.url.contains("/os-hypervisors")
                || req.url.contains("/os-services")
            {
                return Ok(OpenStackHttpResponse {
                    status: 403,
                    headers: BTreeMap::new(),
                    body: "{}".into(),
                });
            }
            if req.method == "GET" && req.url.contains("/images") {
                return ok(
                    json!({"images": [{"id": "img-1", "name": "cirros", "status": "active", "size": 100}]}),
                );
            }
            if req.method == "GET" && req.url.contains("/flavors") {
                return ok(
                    json!({"flavors": [{"id": "flv-1", "name": "m1.tiny", "ram": 128, "vcpus": 1, "disk": 1}]}),
                );
            }
            if req.method == "GET" && req.url.contains("/v2.0/networks") {
                return ok(
                    json!({"networks": [{"id": "net-1", "name": "priv", "router:external": false, "status": "ACTIVE", "tenant_id": "p1", "subnets": ["sub-1"]}]}),
                );
            }
            if req.method == "POST" && req.url.ends_with("/servers") {
                return Ok(OpenStackHttpResponse {
                    status: 202,
                    headers: BTreeMap::new(),
                    body: json!({"server": {"id": "srv-a"}}).to_string(),
                });
            }
            if req.method == "GET" && req.url.contains("/os-instance-actions") {
                return ok(json!({"instanceActions": [
                    {"action": "create", "message": "ok"},
                    {"action": "attach_volume", "message": "Cinder rejected attachment"}
                ]}));
            }
            if req.method == "GET" && req.url.contains("/servers/srv-a") {
                return ok(json!({"server": {"id": "srv-a", "status": "ACTIVE"}}));
            }
            if req.method == "DELETE" && req.url.contains("/servers/srv-a") {
                return Ok(OpenStackHttpResponse {
                    status: 204,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.method == "POST" && req.url.ends_with("/volumes") {
                return Ok(OpenStackHttpResponse {
                    status: 202,
                    headers: BTreeMap::new(),
                    body: json!({"volume": {"id": "vol-a"}}).to_string(),
                });
            }
            if req.method == "GET" && req.url.contains("/volumes/vol-a") {
                return ok(json!({"volume": {"id": "vol-a", "status": "available"}}));
            }
            if req.method == "POST" && req.url.contains("/os-volume_attachments") {
                return Ok(OpenStackHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: json!({"volumeAttachment": {"volumeId": "vol-a"}}).to_string(),
                });
            }
            if req.method == "DELETE" && req.url.contains("/volumes/") {
                return Ok(OpenStackHttpResponse {
                    status: 202,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            ok(json!({"servers": [], "volumes": [], "security_groups": [], "floatingips": []}))
        }
    }
    let att_deps = OpenStackCheckDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })),
        create_transport: Arc::new(|_, _, _| Arc::new(AttachFailTransport)),
        clock: FakeClock::new(1_700_000_000_000),
        ping: Arc::new(|_, _| Box::pin(async { false })),
        random_hex: Arc::new(|_| "654321".to_string()),
        random_uuid: Arc::new(|| "11111111-2222-3333-4444-555555555555".to_string()),
        backoff: Arc::new(OpenStackBackoffMemory::default()),
        user_agent: "test".into(),
        report_retry_delay: Duration::ZERO,
    };
    let att_job = OpenStackLifecycleCheckJob {
        is_sweep_only: false,
        options: OpenStackLifecycleCheckOptions {
            is_volume_enabled: true,
            is_floating_ip_enabled: false,
            ..OpenStackLifecycleCheckOptions::default()
        },
        ..jan_job
    };
    let att_runs = run_openstack_lifecycle_check(&att_job, &att_deps).await;
    assert_eq!(att_runs[0].status, "Failed");
    assert_eq!(att_runs[0].failed_step.as_deref(), Some("volume_attach"));

    Ok(())
}

#[tokio::test]
async fn openstack_keystone_memory_backoff_and_password_scope_diagnosis_cover_all_paths(
) -> TestResult {
    // 1. OpenStackBackoffMemory eviction, record_success, clear
    let backoff = OpenStackBackoffMemory::default();
    for i in 0..510 {
        backoff.record_failure(OpenStackBackoffFailure {
            key: &format!("k-{i}"),
            now_ms: 1_000,
            random: 0.5,
            base_in_ms: 1_000,
            max_in_ms: 60_000,
            code: OpenStackCollectionErrorCode::ApiError,
            message: "err".into(),
            presented_certificate: None,
        });
    }
    backoff.record_success("k-509");
    assert!(backoff.check("k-509", 1_000).is_none());
    backoff.clear();
    assert!(backoff.check("k-508", 1_000).is_none());

    // 2. OpenStackCollectorMemory: Default, Debug, sessions (with/without expiry), forget, instance states, remember/recall, clear
    let mem = OpenStackCollectorMemory::default();
    assert!(format!("{mem:?}").contains("OpenStackCollectorMemory"));

    let mk_tok = |exp: Option<i64>| OpenStackToken {
        id: "tok-1".into(),
        expires_at: exp,
        project_id: Some("p1".into()),
        project_name: Some("proj".into()),
        role_names: vec!["reader".into()],
        is_admin_project: false,
        is_unrestricted: false,
        has_access_rules: false,
        catalog: Vec::new(),
    };
    mem.set_session("s1".into(), mk_tok(Some(10_000_000)), HashSet::new(), 1_000);
    assert!(mem.get_session("s1", 1_000).is_some());
    assert!(mem.get_session("s1", 10_000_000).is_none()); // expired -> removed!

    mem.set_session("s2".into(), mk_tok(None), HashSet::new(), 1_000);
    assert!(mem.get_session("s2", 2_000).is_some());
    mem.forget_session("s2");
    assert!(mem.get_session("s2", 2_000).is_none());

    // Trigger BoundedMap eviction on instance_states (cap=32) + stale timeout eviction
    for i in 0..35 {
        mem.set_instance_state(
            format!("inst-{i}"),
            crate::openstack::keystone::OpenStackInstanceState {
                servers: HashMap::new(),
                last_full_read_at: 1_000,
                cursor: "2026-01-01T00:00:00Z".into(),
                is_own_project_only: false,
                last_used_at: 1_000,
            },
        );
    }
    assert!(mem.get_instance_state("inst-34", 2_000).is_some());
    assert!(mem.get_instance_state("inst-34", 5_000_000).is_none()); // stale > 1h

    mem.remember("v1".into(), 42u64, 1_000);
    assert_eq!(mem.recall::<u64>("v1", 5_000, 3_000), Some(42));
    assert_eq!(mem.recall::<u64>("v1", 1_000, 3_000), None); // expired
    assert_eq!(mem.recall::<String>("v1", 5_000, 3_000), None); // wrong type

    mem.clear();
    assert_eq!(mem.recall::<u64>("v1", 5_000, 1_000), None);

    // 3. OpenStackKeystoneSession Debug + diagnose_password_scope (app cred, 401, 201 + DELETE revoke)
    let tok_for_sess = mk_tok(None);
    let sess = OpenStackKeystoneSession::new(
        tok_for_sess.clone(),
        true,
        HashSet::new(),
        Arc::new(move || {
            let t = tok_for_sess.clone();
            Box::pin(async move { Ok(t) })
        }),
    );
    assert!(format!("{sess:?}").contains("OpenStackKeystoneSession"));

    #[derive(Debug)]
    struct ScopeDiagTransport {
        status: u16,
        revoked: Arc<AtomicBool>,
    }
    #[async_trait]
    impl OpenStackTransport for ScopeDiagTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            if req.method == "DELETE" {
                self.revoked.store(true, Ordering::SeqCst);
                return Ok(OpenStackHttpResponse {
                    status: 204,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            let mut headers = BTreeMap::new();
            headers.insert("x-subject-token".into(), vec!["unscoped-tok".into()]);
            Ok(OpenStackHttpResponse {
                status: self.status,
                headers,
                body: "{}".into(),
            })
        }
    }
    let app_cred = OpenStackCredential::ApplicationCredential {
        id: "id".into(),
        secret: "sec".into(),
    };
    let pw_cred = OpenStackCredential::Password {
        username: "u".into(),
        password: "p".into(),
        user_domain_name: "Default".into(),
        project_name: "missing-proj".into(),
        project_domain_name: "Default".into(),
    };
    let revoked = Arc::new(AtomicBool::new(false));
    let tr_ok = ScopeDiagTransport {
        status: 201,
        revoked: Arc::clone(&revoked),
    };
    assert!(
        diagnose_password_scope("https://ks.example.com", &app_cred, &tr_ok, "ua")
            .await
            .is_none()
    );
    let diag = diagnose_password_scope("https://ks.example.com", &pw_cred, &tr_ok, "ua").await;
    assert!(matches!(
        diag,
        Some(OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::WrongProjectScope,
            ..
        })
    ));
    assert!(revoked.load(Ordering::SeqCst));

    let tr_fail = ScopeDiagTransport {
        status: 401,
        revoked: Arc::new(AtomicBool::new(false)),
    };
    assert!(
        diagnose_password_scope("https://ks.example.com", &pw_cred, &tr_fail, "ua")
            .await
            .is_none()
    );

    Ok(())
}

#[tokio::test]
async fn openstack_keystone_token_expiry_relogin_pagination_and_mod_error_branches() -> TestResult {
    // 1. Keystone token expiry on 401 -> single-flight renew_after_401 succeeds and retries
    //    service call with fresh token; second 401 when renewal fails latches renewal_failure.
    let login_calls = Arc::new(AtomicUsize::new(0));
    let login_calls_c = Arc::clone(&login_calls);
    let initial_tok = OpenStackToken {
        id: "tok-expired".into(),
        expires_at: Some(1_000),
        project_id: Some("proj-1".into()),
        project_name: Some("demo".into()),
        role_names: vec!["reader".into()],
        is_admin_project: false,
        is_unrestricted: false,
        has_access_rules: true,
        catalog: Vec::new(),
    };
    let renewed_tok = OpenStackToken {
        id: "tok-fresh".into(),
        ..initial_tok.clone()
    };
    let renewed_tok_c = renewed_tok.clone();
    let session = Arc::new(OpenStackKeystoneSession::new(
        initial_tok.clone(),
        false,
        HashSet::new(),
        Arc::new(move || {
            let n = login_calls_c.fetch_add(1, Ordering::SeqCst);
            let t = renewed_tok_c.clone();
            Box::pin(async move {
                if n == 0 {
                    Ok(t)
                } else {
                    Err(OpenStackTransportError::Collection {
                        code: OpenStackCollectionErrorCode::InvalidCredential,
                        message: "credential revoked".into(),
                    })
                }
            })
        }),
    ));

    #[derive(Debug)]
    struct TokenExpiryAndPagingTransport {
        req_count: AtomicUsize,
        mode: Mutex<String>,
    }
    #[async_trait]
    impl OpenStackTransport for TokenExpiryAndPagingTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            self.req_count.fetch_add(1, Ordering::SeqCst);
            let mode = self.mode.lock().clone();
            match mode.as_str() {
                "expire_once" => {
                    if req.headers.get("X-Auth-Token").map(String::as_str) == Some("tok-expired") {
                        Ok(json_http(
                            401,
                            json!({"error": {"message": "token expired"}}),
                        ))
                    } else {
                        Ok(json_http(200, json!({"servers": [{"id": "s1"}]})))
                    }
                }
                "always_401" => Ok(json_http(
                    401,
                    json!({"error": {"message": "unauthorized"}}),
                )),
                "page2_fails" => {
                    if req.url.contains("marker=s1") {
                        Ok(json_http(
                            500,
                            json!({"error": {"message": "page 2 exploded"}}),
                        ))
                    } else {
                        Ok(json_http(
                            200,
                            json!({
                                "servers": [{"id": "s1"}],
                                "servers_links": [{"rel": "next", "href": "https://nova.test/v2.1/servers?marker=s1"}]
                            }),
                        ))
                    }
                }
                "circular_next" => Ok(json_http(
                    200,
                    json!({
                        "images": [{"id": "img-1"}],
                        "next": "/v2/images?limit=2"
                    }),
                )),
                "bare_list_pages" => {
                    if req.url.contains("marker=b2") {
                        Ok(json_http(200, json!([])))
                    } else {
                        Ok(json_http(200, json!([{"name": "b1"}, {"name": "b2"}])))
                    }
                }
                "projects_403" => Ok(json_http(403, json!({"error": {"message": "forbidden"}}))),
                _ => Ok(json_http(200, json!({}))),
            }
        }
    }

    let tr = Arc::new(TokenExpiryAndPagingTransport {
        req_count: AtomicUsize::new(0),
        mode: Mutex::new("expire_once".into()),
    });
    let clock = FakeClock::new(100_000);
    let client = OpenStackServiceClient::new(OpenStackServiceClientOptions {
        service: OpenStackServiceType::Compute,
        region_name: "RegionOne".into(),
        base_url: "https://nova.test/v2.1".into(),
        transport: tr.clone(),
        clock: clock.clone(),
        deadline_at: 200_000,
        session: Arc::clone(&session),
        user_agent: "OneUptimeProbe/test".into(),
        request_timeout_in_ms: Some(5_000),
        headers: BTreeMap::new(),
        page_size: Some(2),
        usual_answer_in_ms: None,
    });

    // First call sends expired token -> 401 -> renews to tok-fresh -> retries -> 200 OK!
    let ans = client
        .list(OpenStackListOptions {
            read: "servers".into(),
            path: "/servers".into(),
            key: "servers".into(),
            paging: OpenStackPaging::Links,
            query: Vec::new(),
            id_field: None,
            url: None,
        })
        .await
        .map_err(|e| format!("servers list failed: {e:?}"))?;
    assert_eq!(ans.items.len(), 1);
    assert_eq!(login_calls.load(Ordering::SeqCst), 1);
    assert_eq!(session.get_token().id, "tok-fresh");

    // 2. Pagination page-2 HTTP 500 failure surfaces cleanly after retries.
    *tr.mode.lock() = "page2_fails".into();
    let page2_err = client
        .list(OpenStackListOptions {
            read: "servers-p2".into(),
            path: "/servers".into(),
            key: "servers".into(),
            paging: OpenStackPaging::Links,
            query: Vec::new(),
            id_field: None,
            url: None,
        })
        .await
        .err()
        .ok_or("expected page-2 500 failure")?;
    assert!(
        matches!(
            page2_err,
            OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Failing,
                status: 500,
                ..
            }
        ),
        "unexpected error: {page2_err:?}"
    );

    // 3. Circular `next` link stops immediately without infinite loop (seen-URL guard).
    *tr.mode.lock() = "circular_next".into();
    let glance_client = OpenStackServiceClient::new(OpenStackServiceClientOptions {
        service: OpenStackServiceType::Image,
        region_name: "RegionOne".into(),
        base_url: "https://glance.test/v2".into(),
        transport: tr.clone(),
        clock: clock.clone(),
        deadline_at: 200_000,
        session: Arc::clone(&session),
        user_agent: "OneUptimeProbe/test".into(),
        request_timeout_in_ms: Some(5_000),
        headers: BTreeMap::new(),
        page_size: Some(2),
        usual_answer_in_ms: None,
    });
    let circ_err = glance_client
        .list(OpenStackListOptions {
            read: "images".into(),
            path: "/images".into(),
            key: "images".into(),
            paging: OpenStackPaging::Next,
            query: Vec::new(),
            id_field: None,
            url: None,
        })
        .await
        .err()
        .ok_or("expected circular next link to return Malformed error")?;
    assert!(
        matches!(
            circ_err,
            OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Malformed,
                ..
            }
        ),
        "expected Malformed circular-pagination error, got {circ_err:?}"
    );

    // 4. BareList paging terminates cleanly on empty second page.
    *tr.mode.lock() = "bare_list_pages".into();
    let swift_client = OpenStackServiceClient::new(OpenStackServiceClientOptions {
        service: OpenStackServiceType::ObjectStore,
        region_name: "RegionOne".into(),
        base_url: "https://swift.test/v1/AUTH_p1".into(),
        transport: tr.clone(),
        clock: clock.clone(),
        deadline_at: 200_000,
        session: Arc::clone(&session),
        user_agent: "OneUptimeProbe/test".into(),
        request_timeout_in_ms: Some(5_000),
        headers: BTreeMap::new(),
        page_size: Some(2),
        usual_answer_in_ms: None,
    });
    let swift_ans = swift_client
        .list(OpenStackListOptions {
            read: "containers".into(),
            path: String::new(),
            key: "containers".into(),
            paging: OpenStackPaging::BareList,
            query: Vec::new(),
            id_field: Some("name".into()),
            url: None,
        })
        .await
        .map_err(|e| format!("swift list failed: {e:?}"))?;
    assert_eq!(swift_ans.items.len(), 2);

    // 5. create_project_reader falls back to token's own project when /projects returns 403!
    *tr.mode.lock() = "projects_403".into();
    let project_reader = create_project_reader(
        "https://ks.test".into(),
        tr.clone(),
        Arc::clone(&session),
        clock.clone(),
        Some(5_000),
        200_000,
        "RegionOne".into(),
    );
    let fallback_projects = project_reader().await.ok_or("expected fallback project")?;
    assert_eq!(fallback_projects.len(), 1);
    assert_eq!(fallback_projects[0].id, "proj-1");
    assert_eq!(fallback_projects[0].name.as_deref(), Some("demo"));

    // 6. Renewal failure when re-login returns InvalidCredential latches renewal_failure!
    let stale_session = Arc::new(OpenStackKeystoneSession::new(
        initial_tok,
        false,
        HashSet::new(),
        Arc::new(|| {
            Box::pin(async {
                Err(OpenStackTransportError::Collection {
                    code: OpenStackCollectionErrorCode::InvalidCredential,
                    message: "secret expired".into(),
                })
            })
        }),
    ));
    *tr.mode.lock() = "always_401".into();
    let auth_fail_client = OpenStackServiceClient::new(OpenStackServiceClientOptions {
        service: OpenStackServiceType::Compute,
        region_name: "RegionOne".into(),
        base_url: "https://nova.test/v2.1".into(),
        transport: tr.clone(),
        clock: clock.clone(),
        deadline_at: 200_000,
        session: Arc::clone(&stale_session),
        user_agent: "OneUptimeProbe/test".into(),
        request_timeout_in_ms: Some(5_000),
        headers: BTreeMap::new(),
        page_size: Some(10),
        usual_answer_in_ms: None,
    });
    assert!(auth_fail_client
        .get(OpenStackGetOptions {
            read: "limits".into(),
            path: Some("/limits".into()),
            ..Default::default()
        })
        .await
        .is_err());
    assert!(stale_session.get_renewal_failure().is_some());

    // 7. openstack/mod.rs helpers: format_size, login_failure_readings, apply_collection_outcome,
    //    and test_openstack InvalidAddress / NoCatalog / RegionNotFound / NoPermission!
    assert_eq!(format_size(512), "1 KiB");
    assert_eq!(format_size(2 * 1024 * 1024), "2.0 MiB");
    assert_eq!(format_size(15 * 1024 * 1024), "15 MiB");

    let unavail = login_failure_readings(
        &["RegionOne".into()],
        OpenStackCollectionErrorCode::KeystoneFailing,
        1_000,
    );
    assert!(unavail
        .iter()
        .any(|r| r.service == OpenStackServiceType::Identity && r.api_up == Some(false)));
    let auth_bad = login_failure_readings(
        &["RegionOne".into()],
        OpenStackCollectionErrorCode::InvalidCredential,
        1_000,
    );
    assert!(auth_bad.iter().all(|r| r.api_up.is_none()));

    let mk_sum =
        |outcome: &str, code: Option<OpenStackCollectionErrorCode>| OpenStackServiceSummary {
            service: OpenStackServiceType::Compute,
            region_name: "R1".into(),
            outcome: outcome.into(),
            error_code: code,
            error_message: code.map(|_| "boom".into()),
            backing_off_until: None,
            duration_in_ms: 10,
            request_count: 1,
            slowest_answer_in_ms: None,
            paused_for_in_ms: None,
        };
    let mk_report = || OpenStackCollectionReport {
        open_stack_cloud_id: "c1".into(),
        settings_version: 1,
        collected_at: "2026-01-01T00:00:00Z".into(),
        status: String::new(),
        error_code: None,
        error_message: None,
        presented_certificate: None,
        summary: None,
        resource_metrics: None,
        resource_logs: None,
        duration_in_ms: 0,
    };

    let mut r_not_due = mk_report();
    apply_collection_outcome(&mut r_not_due, &[mk_sum("NotDue", None)], None);
    assert_eq!(r_not_due.status, "Succeeded");

    let mut r_refused = mk_report();
    apply_collection_outcome(&mut r_refused, &[mk_sum("Refused", None)], None);
    assert_eq!(r_refused.status, "Failed");
    assert_eq!(
        r_refused.error_code,
        Some(OpenStackCollectionErrorCode::NoPermission)
    );

    let mut r_partial = mk_report();
    apply_collection_outcome(
        &mut r_partial,
        &[
            mk_sum("Succeeded", None),
            mk_sum("Failed", Some(OpenStackCollectionErrorCode::ApiError)),
        ],
        None,
    );
    assert_eq!(r_partial.status, "PartiallySucceeded");
    assert_eq!(
        r_partial.error_code,
        Some(OpenStackCollectionErrorCode::ApiError)
    );

    let mut r_all_fail = mk_report();
    apply_collection_outcome(
        &mut r_all_fail,
        &[mk_sum(
            "Failed",
            Some(OpenStackCollectionErrorCode::TimedOut),
        )],
        None,
    );
    assert_eq!(r_all_fail.status, "Failed");
    assert_eq!(
        r_all_fail.error_code,
        Some(OpenStackCollectionErrorCode::TimedOut)
    );

    // test_openstack: InvalidAddress, NoCatalog, RegionNotFound
    #[derive(Debug)]
    struct TestOsTransport {
        catalog: Mutex<Value>,
    }
    #[async_trait]
    impl OpenStackTransport for TestOsTransport {
        async fn send(
            &self,
            req: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            if req.method == "DELETE" {
                return Ok(json_http(204, json!({})));
            }
            let mut h = BTreeMap::new();
            h.insert("x-subject-token".into(), vec!["tok-t".into()]);
            Ok(OpenStackHttpResponse {
                status: 201,
                headers: h,
                body: json!({
                    "token": {
                        "expires_at": "2030-01-01T00:00:00.000000Z",
                        "project": { "id": "p1", "name": "demo" },
                        "roles": [{ "name": "reader" }],
                        "catalog": self.catalog.lock().clone()
                    }
                })
                .to_string(),
            })
        }
    }
    let test_tr = Arc::new(TestOsTransport {
        catalog: Mutex::new(json!([])),
    });
    let test_tr_c = Arc::clone(&test_tr);
    let test_deps = OpenStackCollectorDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })),
        create_transport: Arc::new(move |_, _| test_tr_c.clone()),
        clock: FakeClock::new(1_000),
        memory: Arc::new(OpenStackCollectorMemory::default()),
        scope_version: "18.8.0".into(),
        max_payload_bytes: None,
        collection_timeout_in_ms: Some(30_000),
        test_timeout_in_ms: Some(30_000),
        request_timeout_in_ms: Some(5_000),
        page_size: Some(50),
        summary_mode_instance_limit: None,
        rolling_bytes_per_collection: None,
    };
    let mk_test_job = |auth_url: &str, regions: Vec<String>| OpenStackConnectionTestJob {
        open_stack_cloud_connection_test_id: "t-err".into(),
        auth_url: auth_url.into(),
        regions,
        endpoint_interface: "public".into(),
        trusted_certificate_fingerprints: Vec::new(),
        credential: OpenStackCredential::ApplicationCredential {
            id: "id".into(),
            secret: "sec".into(),
        },
    };
    let inv = test_openstack(&mk_test_job("ftp://ks.test/v3", vec![]), &test_deps).await;
    assert_eq!(
        inv.error_code,
        Some(OpenStackCollectionErrorCode::InvalidAddress)
    );

    let no_cat = test_openstack(&mk_test_job("https://ks.test/v3", vec![]), &test_deps).await;
    assert_eq!(
        no_cat.error_code,
        Some(OpenStackCollectionErrorCode::NoCatalog)
    );

    *test_tr.catalog.lock() = json!([{
        "type": "compute",
        "name": "nova",
        "endpoints": [{"interface": "public", "region_id": "RegionOne", "url": "https://nova.test/v2.1"}]
    }]);
    let bad_reg = test_openstack(
        &mk_test_job("https://ks.test/v3", vec!["MissingRegion".into()]),
        &test_deps,
    )
    .await;
    assert_eq!(
        bad_reg.error_code,
        Some(OpenStackCollectionErrorCode::RegionNotFound)
    );

    let mut missing_reg_job = full_cloud_job();
    missing_reg_job.auth_url = "https://ks.test/v3".into();
    missing_reg_job.regions = vec!["MissingRegion".into()];
    let bad_col_reg = collect_openstack(&missing_reg_job, &test_deps).await;
    assert_eq!(
        bad_col_reg.error_code,
        Some(OpenStackCollectionErrorCode::RegionNotFound)
    );
    Ok(())
}
