use super::*;
use crate::pinned_tls::{self, sha256_fingerprint_der, PinPolicy};
use crate::vmware::inventory::{
    collect_vmware_inventory, get_inventory_path, get_perf_batch_size, get_swap_rate_sample_count,
    parse_vsan_entity_metrics, read_swap_rates, to_vsphere_bytes_per_second, VMwareComputeResource,
    VMwareDatacenter, VMwareDatastore, VMwareHost, VMwareInventoryCollectorOptions,
    VMwareInventorySnapshot, VMwareResourcePool, VMwareResourcePoolQuickStats, VMwareSwapRates,
    VMwareVirtualMachine, VMwareVsanMetric, VMwareVsanResults, HOST_PERF_COUNTERS,
    SWAP_RATE_PERF_COUNTERS, VM_PERF_COUNTERS,
};
use crate::vmware::otlp::{
    build_vmware_otlp, get_vcenter_metric_definition, host_power_state_of, to_unix_nano,
    vm_power_state_of, MetricKind, MetricValueType,
};
use crate::vmware::soap::{
    moref_xml, read_moref, read_session_cookie, read_soap_fault, MoRef, PerfEntityMetric,
    PerfQuery, PerfSampleInfo, PerfSeries, VSphereAbout, VSphereSessionCache, VSphereSoapClient,
    VSphereSoapError, MAX_CACHED_SESSIONS, SESSION_IDLE_TIMEOUT,
};
use crate::vmware::tls::{
    format_cert_rejection, resolve_vcenter_addresses, VMwarePresentedCertificate,
    VSphereHttpRequest, VSphereHttpResponse, VSphereHttpTransport, VSphereTransport,
    VSphereTransportError,
};
use crate::vmware::xml::{
    decode_xml_entities, local_name, parse_xml, parse_xml_with_limits, XmlLimits, XmlParseError,
};
use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Evaluates whether a peer certificate is acceptable (`judgePeerCertificate` in `VSphereTls.ts`).
fn judge_peer_certificate(
    host: &str,
    der: &[u8],
    authorized: bool,
    authorization_error: Option<&str>,
    trusted_fingerprint: Option<&str>,
) -> Result<(), VSphereTransportError> {
    let pin_policy = PinPolicy::from_optional(trusted_fingerprint.map(ToString::to_string));
    pinned_tls::judge_peer_certificate(der, authorized, authorization_error, &pin_policy, None)
        .map_err(|rejection| format_cert_rejection(host, rejection))
}

impl VMwareCollector {
    /// Collects one vCenter using production DNS, verified TLS, and session caching.
    async fn collect(
        job: &VMwareCollectionJob,
        sessions: &VSphereSessionCache,
        trusted_cas: TrustedCas,
        probe_version: &str,
    ) -> VMwareCollectionReport {
        let deps = VMwareCollectorDeps::production(trusted_cas, probe_version.to_string());
        Self::collect_with_deps(job, sessions, &deps).await
    }

    /// Runs a vCenter connection test using production DNS and verified TLS.
    async fn test(
        job: &VMwareConnectionTestJob,
        trusted_cas: TrustedCas,
        probe_version: &str,
    ) -> VMwareConnectionTestReport {
        let deps = VMwareCollectorDeps::production(trusted_cas, probe_version.to_string());
        Self::test_with_deps(job, &deps).await
    }
}

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn ts(secs: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(secs, 0).single().unwrap_or_else(Utc::now)
}

fn soap_envelope(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><soapenv:Body>{body}</soapenv:Body></soapenv:Envelope>"#
    )
}

fn soap_ok(body: &str) -> VSphereHttpResponse {
    VSphereHttpResponse {
        status: 200,
        headers: BTreeMap::new(),
        body: soap_envelope(body),
    }
}

fn soap_fault_with_obj(
    fault_type: &str,
    fault_string: &str,
    obj: Option<(&str, &str)>,
) -> VSphereHttpResponse {
    let obj_xml = obj
        .map(|(k, v)| format!(r#"<obj type="{k}">{v}</obj>"#))
        .unwrap_or_default();
    VSphereHttpResponse {
        status: 500,
        headers: BTreeMap::new(),
        body: soap_envelope(&format!(
            r#"<soapenv:Fault><faultcode>ServerFaultCode</faultcode><faultstring>{fault_string}</faultstring><detail><{fault_type}Fault xsi:type="{fault_type}">{obj_xml}</{fault_type}Fault></detail></soapenv:Fault>"#
        )),
    }
}

// ---------------------------------------------------------------------------
// 1. vmware/otlp.rs comprehensive metric definitions & OTLP builder tests
// ---------------------------------------------------------------------------

#[test]
fn vcenter_metric_definitions_cover_every_known_and_unknown_metric() {
    let expected_metrics: &[(&str, MetricKind, MetricValueType)] = &[
        // Cluster & datacenter & datastore
        (
            "vcenter.cluster.cpu.effective",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.cpu.limit",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.host.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.memory.effective",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.memory.limit",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.problem",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.vm.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.vm_template.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.vsan.congestions",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.cluster.vsan.latency.avg",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.vsan.operations",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.cluster.vsan.throughput",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.datacenter.cluster.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datacenter.cpu.limit",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datacenter.datastore.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datacenter.disk.space",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datacenter.host.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datacenter.memory.limit",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datacenter.vm.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datastore.disk.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datastore.disk.utilization",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        // Host
        (
            "vcenter.host.cpu.capacity",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.cpu.reserved",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.cpu.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.cpu.utilization",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.disk.latency.avg",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.disk.latency.max",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.disk.throughput",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.memory.capacity",
            MetricKind::Sum,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.memory.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.memory.utilization",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.memory.swap_in.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.memory.swap_out.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.network.packet.drop.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.network.packet.error.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.network.packet.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.network.throughput",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.network.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.vsan.cache.hit_rate",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.vsan.congestions",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.host.vsan.latency.avg",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.vsan.operations",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.vsan.throughput",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        // Resource pool & VM
        (
            "vcenter.resource_pool.cpu.shares",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.resource_pool.cpu.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.resource_pool.memory.ballooned",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.resource_pool.memory.granted",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.resource_pool.memory.shares",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.resource_pool.memory.swapped",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.resource_pool.memory.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.cpu.readiness",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.cpu.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.cpu.utilization",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.vm.disk.latency.avg",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.disk.latency.max",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.disk.throughput",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.disk.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.disk.utilization",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.vm.memory.ballooned",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.memory.swapped",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.memory.swapped_ssd",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.memory.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.memory.utilization",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.vm.memory.swap_in.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.vm.memory.swap_out.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.vm.network.packet.drop.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.vm.network.packet.rate",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.vm.network.throughput",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.network.usage",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.vsan.latency.avg",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.vsan.operations",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.vsan.throughput",
            MetricKind::Gauge,
            MetricValueType::Double,
        ),
        (
            "vcenter.datastore.alarm.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.datastore.problem",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.alarm.count",
            MetricKind::Sum,
            MetricValueType::Int,
        ),
        (
            "vcenter.host.problem",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
        (
            "vcenter.vm.problem",
            MetricKind::Gauge,
            MetricValueType::Int,
        ),
    ];

    for &(name, kind, val_type) in expected_metrics {
        let def = get_vcenter_metric_definition(name);
        assert!(def.is_some(), "missing definition for {name}");
        if let Some(d) = def {
            assert_eq!(d.kind, kind, "kind mismatch for {name}");
            assert_eq!(d.value_type, val_type, "value_type mismatch for {name}");
            assert!(!d.description.is_empty());
            assert!(!d.unit.is_empty());
        }
    }

    assert!(get_vcenter_metric_definition("vcenter.host.unknown").is_none());
    assert!(get_vcenter_metric_definition("vcenter.vm.unknown").is_none());
    assert!(get_vcenter_metric_definition("vcenter.resource_pool.unknown").is_none());
    assert!(get_vcenter_metric_definition("vcenter.cluster.unknown").is_none());

    assert_eq!(host_power_state_of(Some("poweredOn")), "on");
    assert_eq!(host_power_state_of(Some("poweredOff")), "off");
    assert_eq!(host_power_state_of(Some("standBy")), "standby");
    assert_eq!(host_power_state_of(Some("mystery")), "unknown");
    assert_eq!(host_power_state_of(None), "unknown");

    assert_eq!(vm_power_state_of(Some("poweredOn")), "on");
    assert_eq!(vm_power_state_of(Some("poweredOff")), "off");
    assert_eq!(vm_power_state_of(Some("suspended")), "suspended");
    assert_eq!(vm_power_state_of(Some("other")), "unknown");
    assert_eq!(vm_power_state_of(None), "unknown");

    assert_eq!(to_unix_nano(ts(1_700_000_000)), "1700000000000000000");
}

#[test]
fn build_vmware_otlp_emits_every_entity_perf_swap_vsan_and_warning_branch() {
    let mut counter_names = HashMap::new();
    let mut next_id = 1i64;
    let mut id_of = HashMap::new();
    for &c in HOST_PERF_COUNTERS
        .iter()
        .chain(VM_PERF_COUNTERS.iter())
        .chain(SWAP_RATE_PERF_COUNTERS.iter())
    {
        if !id_of.contains_key(c) {
            counter_names.insert(next_id, c.to_string());
            id_of.insert(c, next_id);
            next_id += 1;
        }
    }
    counter_names.insert(999, "ignored.counter.average".to_string());

    let collected_at = ts(1_700_000_000);
    let sample_ts = "2023-11-14T22:13:20Z".to_string();

    let host_series: Vec<PerfSeries> = HOST_PERF_COUNTERS
        .iter()
        .map(|&name| PerfSeries {
            counter_id: id_of[name],
            instance: "vmnic0".to_string(),
            values: vec![40, 80], // second index has invalid timestamp; third none
        })
        .chain([
            PerfSeries {
                counter_id: 999,
                instance: String::new(),
                values: vec![1],
            },
            PerfSeries {
                counter_id: 12345, // unknown counter id
                instance: String::new(),
                values: vec![1],
            },
        ])
        .collect();

    let vm_series: Vec<PerfSeries> = VM_PERF_COUNTERS
        .iter()
        .map(|&name| PerfSeries {
            counter_id: id_of[name],
            instance: "scsi0:0".to_string(),
            values: vec![60],
        })
        .chain([PerfSeries {
            counter_id: 999,
            instance: String::new(),
            values: vec![5],
        }])
        .collect();

    let mut computes = BTreeMap::new();
    computes.insert(
        "domain-c1".to_string(),
        VMwareComputeResource {
            mo_ref: MoRef {
                kind: "ClusterComputeResource".to_string(),
                value: "domain-c1".to_string(),
            },
            name: "ProdCluster".to_string(),
            is_cluster: true,
            host_refs: vec!["host-1".to_string(), "host-3".to_string()],
            total_cpu: Some(64_000.0),
            total_memory: Some(137_438_953_472.0),
            effective_cpu: Some(60_000.0),
            effective_memory: Some(128_000.0),
            num_hosts: Some(2.0),
            num_effective_hosts: Some(1.0),
            overall_status: Some("green".to_string()),
            vsan_enabled: true,
            vsan_uuid: Some("vsan-cluster-1".to_string()),
        },
    );
    computes.insert(
        "domain-s1".to_string(),
        VMwareComputeResource {
            mo_ref: MoRef {
                kind: "ComputeResource".to_string(),
                value: "domain-s1".to_string(),
            },
            name: "StandaloneCompute".to_string(),
            is_cluster: false,
            host_refs: vec!["host-2".to_string()],
            total_cpu: None,
            total_memory: None,
            effective_cpu: None,
            effective_memory: None,
            num_hosts: None,
            num_effective_hosts: None,
            overall_status: Some("yellow".to_string()),
            vsan_enabled: false,
            vsan_uuid: None,
        },
    );
    computes.insert(
        "domain-empty".to_string(),
        VMwareComputeResource {
            mo_ref: MoRef {
                kind: "ComputeResource".to_string(),
                value: "domain-empty".to_string(),
            },
            name: "EmptyStandalone".to_string(),
            is_cluster: false,
            host_refs: vec![],
            total_cpu: None,
            total_memory: None,
            effective_cpu: None,
            effective_memory: None,
            num_hosts: None,
            num_effective_hosts: None,
            overall_status: None,
            vsan_enabled: false,
            vsan_uuid: None,
        },
    );

    let mut hosts = BTreeMap::new();
    hosts.insert(
        "host-1".to_string(),
        VMwareHost {
            mo_ref: MoRef {
                kind: "HostSystem".to_string(),
                value: "host-1".to_string(),
            },
            name: "esxi-01.lab".to_string(),
            power_state: Some("poweredOn".to_string()),
            memory_size: Some(68_719_476_736.0),
            num_cpu_cores: Some(16.0),
            cpu_mhz: Some(2400.0),
            vsan_node_uuid: Some("vsan-host-1".to_string()),
            overall_memory_usage: Some(16_384.0),
            overall_cpu_usage: Some(8_000.0),
            overall_status: Some("green".to_string()),
            vm_refs: vec![
                "vm-on".to_string(),
                "vm-vapp".to_string(),
                "vm-off".to_string(),
                "vm-susp".to_string(),
                "vm-tpl".to_string(),
                "vm-no-config".to_string(),
                "vm-no-host-ref".to_string(),
                "vm-no-pool".to_string(),
                "vm-pool-no-path".to_string(),
            ],
            parent_ref: Some("domain-c1".to_string()),
        },
    );
    hosts.insert(
        "host-2".to_string(),
        VMwareHost {
            mo_ref: MoRef {
                kind: "HostSystem".to_string(),
                value: "host-2".to_string(),
            },
            name: "esxi-standalone.lab".to_string(),
            power_state: Some("poweredOff".to_string()),
            memory_size: Some(34_359_738_368.0),
            num_cpu_cores: Some(8.0),
            cpu_mhz: Some(2000.0),
            vsan_node_uuid: None,
            overall_memory_usage: None,
            overall_cpu_usage: None,
            overall_status: Some("red".to_string()),
            vm_refs: vec![],
            parent_ref: Some("domain-s1".to_string()),
        },
    );
    hosts.insert(
        "host-3".to_string(),
        VMwareHost {
            mo_ref: MoRef {
                kind: "HostSystem".to_string(),
                value: "host-3".to_string(),
            },
            name: "esxi-standby.lab".to_string(),
            power_state: Some("standBy".to_string()),
            memory_size: None,
            num_cpu_cores: None,
            cpu_mhz: None,
            vsan_node_uuid: None,
            overall_memory_usage: Some(100.0),
            overall_cpu_usage: Some(50.0),
            overall_status: Some("gray".to_string()),
            vm_refs: vec![],
            parent_ref: Some("domain-c1".to_string()),
        },
    );
    hosts.insert(
        "host-orphan".to_string(),
        VMwareHost {
            mo_ref: MoRef {
                kind: "HostSystem".to_string(),
                value: "host-orphan".to_string(),
            },
            name: "esxi-orphan.lab".to_string(),
            power_state: None,
            memory_size: None,
            num_cpu_cores: None,
            cpu_mhz: None,
            vsan_node_uuid: None,
            overall_memory_usage: None,
            overall_cpu_usage: None,
            overall_status: Some("unknown".to_string()),
            vm_refs: vec![],
            parent_ref: None,
        },
    );

    let mut resource_pools = BTreeMap::new();
    resource_pools.insert(
        "resgroup-1".to_string(),
        VMwareResourcePool {
            mo_ref: MoRef {
                kind: "ResourcePool".to_string(),
                value: "resgroup-1".to_string(),
            },
            is_virtual_app: false,
            name: "ProdPool".to_string(),
            owner_ref: Some("domain-c1".to_string()),
            inventory_path: Some("/DC1/host/ProdCluster/Resources/ProdPool".to_string()),
            cpu_shares: Some(4000.0),
            memory_shares: Some(163840.0),
            quick_stats: Some(VMwareResourcePoolQuickStats {
                overall_cpu_usage: Some(1500.0),
                guest_memory_usage: Some(4096.0),
                host_memory_usage: Some(4200.0),
                overhead_memory: Some(104.0),
                swapped_memory: Some(10.0),
                ballooned_memory: Some(5.0),
                private_memory: Some(3900.0),
                shared_memory: Some(196.0),
            }),
        },
    );
    resource_pools.insert(
        "resgroup-standalone".to_string(),
        VMwareResourcePool {
            mo_ref: MoRef {
                kind: "ResourcePool".to_string(),
                value: "resgroup-standalone".to_string(),
            },
            is_virtual_app: false,
            name: "StandalonePool".to_string(),
            owner_ref: Some("domain-s1".to_string()),
            inventory_path: Some("/DC1/host/StandaloneCompute/Resources".to_string()),
            cpu_shares: Some(1000.0),
            memory_shares: Some(2000.0),
            quick_stats: None,
        },
    );
    resource_pools.insert(
        "vapp-1".to_string(),
        VMwareResourcePool {
            mo_ref: MoRef {
                kind: "VirtualApp".to_string(),
                value: "vapp-1".to_string(),
            },
            is_virtual_app: true,
            name: "MyVApp".to_string(),
            owner_ref: Some("domain-c1".to_string()),
            inventory_path: Some("/DC1/vm/MyVApp".to_string()),
            cpu_shares: None,
            memory_shares: None,
            quick_stats: None,
        },
    );
    // Warning pools: missing owner, standalone without host, missing inventory_path
    resource_pools.insert(
        "resgroup-no-owner".to_string(),
        VMwareResourcePool {
            mo_ref: MoRef {
                kind: "ResourcePool".to_string(),
                value: "resgroup-no-owner".to_string(),
            },
            is_virtual_app: false,
            name: "NoOwnerPool".to_string(),
            owner_ref: None,
            inventory_path: Some("/DC1/noowner".to_string()),
            cpu_shares: None,
            memory_shares: None,
            quick_stats: None,
        },
    );
    resource_pools.insert(
        "resgroup-empty-host".to_string(),
        VMwareResourcePool {
            mo_ref: MoRef {
                kind: "ResourcePool".to_string(),
                value: "resgroup-empty-host".to_string(),
            },
            is_virtual_app: false,
            name: "EmptyHostPool".to_string(),
            owner_ref: Some("domain-empty".to_string()),
            inventory_path: Some("/DC1/emptyhost".to_string()),
            cpu_shares: None,
            memory_shares: None,
            quick_stats: None,
        },
    );
    resource_pools.insert(
        "resgroup-no-path".to_string(),
        VMwareResourcePool {
            mo_ref: MoRef {
                kind: "ResourcePool".to_string(),
                value: "resgroup-no-path".to_string(),
            },
            is_virtual_app: false,
            name: "NoPathPool".to_string(),
            owner_ref: Some("domain-c1".to_string()),
            inventory_path: None,
            cpu_shares: None,
            memory_shares: None,
            quick_stats: None,
        },
    );

    let mut vms = BTreeMap::new();
    vms.insert(
        "vm-on".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-on".to_string(),
            },
            name: "web-01".to_string(),
            has_config: true,
            num_cpu: Some(4.0),
            instance_uuid: Some("vm-uuid-on".to_string()),
            is_template: false,
            power_state: Some("poweredOn".to_string()),
            max_cpu_usage: Some(9600.0),
            guest_memory_usage: Some(2048.0),
            ballooned_memory: Some(16.0),
            swapped_memory: Some(8.0),
            ssd_swapped_memory: Some(4.0),
            overall_cpu_usage: Some(2400.0),
            overall_cpu_readiness: Some(12.0),
            overall_status: Some("green".to_string()),
            memory_size_mb: Some(4096.0),
            has_storage: true,
            storage_committed: Some(20_000_000_000.0),
            storage_uncommitted: Some(30_000_000_000.0),
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: Some("resgroup-1".to_string()),
        },
    );
    vms.insert(
        "vm-vapp".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-vapp".to_string(),
            },
            name: "app-in-vapp".to_string(),
            has_config: true,
            num_cpu: Some(2.0),
            instance_uuid: Some("vm-uuid-vapp".to_string()),
            is_template: false,
            power_state: Some("poweredOn".to_string()),
            max_cpu_usage: None, // uses num_cpu * host.cpu_mhz
            guest_memory_usage: Some(512.0),
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: Some(1000.0),
            overall_cpu_readiness: Some(0.0),
            overall_status: Some("yellow".to_string()),
            memory_size_mb: Some(2048.0),
            has_storage: true,
            storage_committed: Some(10_000.0),
            storage_uncommitted: Some(0.0),
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: Some("vapp-1".to_string()),
        },
    );
    vms.insert(
        "vm-off".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-off".to_string(),
            },
            name: "off-01".to_string(),
            has_config: true,
            num_cpu: Some(2.0),
            instance_uuid: None,
            is_template: false,
            power_state: Some("poweredOff".to_string()),
            max_cpu_usage: None,
            guest_memory_usage: None,
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: None,
            overall_cpu_readiness: None,
            overall_status: Some("gray".to_string()),
            memory_size_mb: Some(1024.0),
            has_storage: true,
            storage_committed: Some(5000.0),
            storage_uncommitted: Some(5000.0),
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: Some("resgroup-1".to_string()),
        },
    );
    vms.insert(
        "vm-susp".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-susp".to_string(),
            },
            name: "susp-01".to_string(),
            has_config: true,
            num_cpu: Some(2.0),
            instance_uuid: None,
            is_template: false,
            power_state: Some("suspended".to_string()),
            max_cpu_usage: None,
            guest_memory_usage: None,
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: None,
            overall_cpu_readiness: None,
            overall_status: Some("red".to_string()),
            memory_size_mb: Some(1024.0),
            has_storage: true,
            storage_committed: Some(1000.0),
            storage_uncommitted: Some(1000.0),
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: Some("resgroup-1".to_string()),
        },
    );
    vms.insert(
        "vm-tpl".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-tpl".to_string(),
            },
            name: "ubuntu-tpl".to_string(),
            has_config: true,
            num_cpu: Some(2.0),
            instance_uuid: Some("tpl-uuid-1".to_string()),
            is_template: true,
            power_state: Some("poweredOff".to_string()),
            max_cpu_usage: None,
            guest_memory_usage: None,
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: None,
            overall_cpu_readiness: None,
            overall_status: Some("green".to_string()),
            memory_size_mb: Some(2048.0),
            has_storage: true,
            storage_committed: Some(2000.0),
            storage_uncommitted: Some(0.0),
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: None,
        },
    );
    // Edge-case VMs exercising skip/warning paths
    vms.insert(
        "vm-no-config".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-no-config".to_string(),
            },
            name: "no-config".to_string(),
            has_config: false,
            num_cpu: None,
            instance_uuid: None,
            is_template: false,
            power_state: Some("poweredOff".to_string()),
            max_cpu_usage: None,
            guest_memory_usage: None,
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: None,
            overall_cpu_readiness: None,
            overall_status: None,
            memory_size_mb: None,
            has_storage: false,
            storage_committed: None,
            storage_uncommitted: None,
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: Some("resgroup-1".to_string()),
        },
    );
    vms.insert(
        "vm-no-host-ref".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-no-host-ref".to_string(),
            },
            name: "no-host-ref".to_string(),
            has_config: true,
            num_cpu: None,
            instance_uuid: None,
            is_template: false,
            power_state: Some("poweredOff".to_string()),
            max_cpu_usage: None,
            guest_memory_usage: None,
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: None,
            overall_cpu_readiness: None,
            overall_status: None,
            memory_size_mb: None,
            has_storage: true,
            storage_committed: Some(0.0),
            storage_uncommitted: Some(0.0),
            host_ref: None,
            resource_pool_ref: Some("resgroup-1".to_string()),
        },
    );
    vms.insert(
        "vm-no-pool".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-no-pool".to_string(),
            },
            name: "no-pool".to_string(),
            has_config: true,
            num_cpu: None,
            instance_uuid: None,
            is_template: false,
            power_state: Some("poweredOff".to_string()),
            max_cpu_usage: None,
            guest_memory_usage: None,
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: None,
            overall_cpu_readiness: None,
            overall_status: None,
            memory_size_mb: None,
            has_storage: true,
            storage_committed: Some(0.0),
            storage_uncommitted: Some(0.0),
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: None,
        },
    );
    vms.insert(
        "vm-pool-no-path".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-pool-no-path".to_string(),
            },
            name: "pool-no-path".to_string(),
            has_config: true,
            num_cpu: None,
            instance_uuid: None,
            is_template: false,
            power_state: Some("poweredOff".to_string()),
            max_cpu_usage: None,
            guest_memory_usage: None,
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: None,
            overall_cpu_readiness: None,
            overall_status: None,
            memory_size_mb: None,
            has_storage: true,
            storage_committed: Some(0.0),
            storage_uncommitted: Some(0.0),
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: Some("resgroup-no-path".to_string()),
        },
    );
    vms.insert(
        "vm-orphan".to_string(),
        VMwareVirtualMachine {
            mo_ref: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-orphan".to_string(),
            },
            name: "orphan-vm".to_string(),
            has_config: true,
            num_cpu: None,
            instance_uuid: None,
            is_template: false,
            power_state: Some("poweredOff".to_string()),
            max_cpu_usage: None,
            guest_memory_usage: None,
            ballooned_memory: None,
            swapped_memory: None,
            ssd_swapped_memory: None,
            overall_cpu_usage: None,
            overall_cpu_readiness: None,
            overall_status: None,
            memory_size_mb: None,
            has_storage: true,
            storage_committed: Some(0.0),
            storage_uncommitted: Some(0.0),
            host_ref: Some("host-1".to_string()),
            resource_pool_ref: Some("resgroup-1".to_string()),
        },
    );

    let mut host_perf = BTreeMap::new();
    host_perf.insert(
        "host-1".to_string(),
        PerfEntityMetric {
            entity: MoRef {
                kind: "HostSystem".to_string(),
                value: "host-1".to_string(),
            },
            sample_info: vec![
                PerfSampleInfo {
                    timestamp: sample_ts.clone(),
                    interval: 20,
                },
                PerfSampleInfo {
                    timestamp: "invalid-timestamp".to_string(),
                    interval: 20,
                },
            ],
            series: host_series,
        },
    );
    let mut vm_perf = BTreeMap::new();
    vm_perf.insert(
        "vm-on".to_string(),
        PerfEntityMetric {
            entity: MoRef {
                kind: "VirtualMachine".to_string(),
                value: "vm-on".to_string(),
            },
            sample_info: vec![PerfSampleInfo {
                timestamp: sample_ts,
                interval: 20,
            }],
            series: vm_series,
        },
    );

    let mut host_swap_rates = BTreeMap::new();
    host_swap_rates.insert(
        "host-1".to_string(),
        VMwareSwapRates {
            swap_out_bytes_per_second: Some(1024.0),
            swap_in_bytes_per_second: Some(512.0),
            sampled_at: collected_at,
        },
    );
    let mut vm_swap_rates = BTreeMap::new();
    vm_swap_rates.insert(
        "vm-on".to_string(),
        VMwareSwapRates {
            swap_out_bytes_per_second: Some(256.0),
            swap_in_bytes_per_second: Some(128.0),
            sampled_at: collected_at,
        },
    );

    let mk_vsan = |labels: &[&str], interval: i64| -> Vec<VMwareVsanMetric> {
        labels
            .iter()
            .map(|&label| VMwareVsanMetric {
                label: label.to_string(),
                interval_in_seconds: interval,
                timestamps: vec![collected_at],
                values: vec![300, 999], // second value has no matching timestamp
            })
            .collect()
    };

    let mut vsan = VMwareVsanResults::default();
    vsan.clusters_by_uuid.insert(
        "vsan-cluster-1".to_string(),
        mk_vsan(
            &[
                "iopsRead",
                "iopsWrite",
                "throughputRead",
                "throughputWrite",
                "latencyAvgRead",
                "latencyAvgWrite",
                "congestion",
                "unknownLabel",
            ],
            300,
        ),
    );
    vsan.hosts_by_uuid.insert(
        "vsan-host-1".to_string(),
        mk_vsan(
            &[
                "iopsRead",
                "iopsWrite",
                "throughputRead",
                "throughputWrite",
                "latencyAvgRead",
                "latencyAvgWrite",
                "congestion",
                "clientCacheHitRate",
            ],
            0, // tests fallback to 300.0 interval
        ),
    );
    vsan.vms_by_uuid.insert(
        "vm-uuid-on".to_string(),
        mk_vsan(
            &[
                "iopsRead",
                "iopsWrite",
                "throughputRead",
                "throughputWrite",
                "latencyRead",
                "latencyWrite",
                "congestion", // ignored for VM
            ],
            300,
        ),
    );

    let dc = VMwareDatacenter {
        mo_ref: MoRef {
            kind: "Datacenter".to_string(),
            value: "datacenter-1".to_string(),
        },
        name: "DC1".to_string(),
        datastores: vec![
            VMwareDatastore {
                mo_ref: MoRef {
                    kind: "Datastore".to_string(),
                    value: "datastore-1".to_string(),
                },
                name: "NVMe-01".to_string(),
                capacity: Some(1_000_000.0),
                free_space: Some(400_000.0),
                overall_status: None,
            },
            VMwareDatastore {
                mo_ref: MoRef {
                    kind: "Datastore".to_string(),
                    value: "datastore-empty".to_string(),
                },
                name: "Empty-DS".to_string(),
                capacity: None,
                free_space: None,
                overall_status: None,
            },
        ],
        computes,
        hosts,
        resource_pools,
        vms,
        host_perf,
        vm_perf,
        host_swap_rates,
        vm_swap_rates,
        vsan,
        problems: None,
    };

    let snapshot = VMwareInventorySnapshot {
        about: VSphereAbout {
            name: Some("VMware vCenter Server".to_string()),
            version: Some("8.0.2".to_string()),
            ..Default::default()
        },
        datacenters: vec![dc],
        counter_names,
        collected_at,
        warnings: vec![],
    };

    let built = build_vmware_otlp(&snapshot, "18.8.0");
    assert_eq!(built.datacenter_count, 1);
    assert_eq!(built.cluster_count, 1);
    assert_eq!(built.host_count, 4);
    assert_eq!(built.vm_count, 9);
    assert_eq!(built.powered_on_vm_count, 2);
    assert_eq!(built.template_count, 1);
    assert_eq!(built.datastore_count, 2);
    assert_eq!(built.resource_pool_count, 5);
    assert!(built.resource_count >= 10);
    assert!(built.datapoint_count >= 100);
    // Warnings for orphan host, orphan VM, broken pools, broken VMs
    assert!(built.warnings.iter().any(|w| w.contains("esxi-orphan.lab")));
    assert!(built.warnings.iter().any(|w| w.contains("orphan-vm")));
    assert!(built.warnings.iter().any(|w| w.contains("NoOwnerPool")));
    assert!(built.warnings.iter().any(|w| w.contains("EmptyHostPool")));
    assert!(built.warnings.iter().any(|w| w.contains("NoPathPool")));
    assert!(built.warnings.iter().any(|w| w.contains("no-host-ref")));
    assert!(built.warnings.iter().any(|w| w.contains("no-pool")));
    assert!(built.warnings.iter().any(|w| w.contains("pool-no-path")));

    let json_text = serde_json::to_string(&built.resource_metrics).unwrap_or_default();
    for required in [
        "vcenter.datastore.disk.utilization",
        "vcenter.resource_pool.memory.granted",
        "vcenter.host.cpu.reserved",
        "vcenter.host.network.packet.error.rate",
        "vcenter.host.memory.swap_out.rate",
        "vcenter.host.vsan.cache.hit_rate",
        "vcenter.vm.disk.latency.avg",
        "vcenter.vm.memory.swap_in.rate",
        "vcenter.vm.vsan.operations",
        "vcenter.virtual_app.inventory_path",
        "vcenter.vm_template.name",
        "vcenter.cluster.vsan.congestions",
        "vcenter.datacenter.disk.space",
    ] {
        assert!(json_text.contains(required), "missing metric {required}");
    }
}

// ---------------------------------------------------------------------------
// 2. vmware/inventory.rs pure helpers & full collect_vmware_inventory
// ---------------------------------------------------------------------------

#[test]
fn inventory_helpers_handle_units_batches_swap_rates_vsan_and_paths() -> TestResult {
    assert_eq!(
        to_vsphere_bytes_per_second(2.0, Some("kiloBytesPerSecond")),
        Some(2048.0)
    );
    assert_eq!(
        to_vsphere_bytes_per_second(1.0, Some("megaBytesPerSecond")),
        Some(1_048_576.0)
    );
    assert_eq!(
        to_vsphere_bytes_per_second(-1.0, Some("kiloBytesPerSecond")),
        None
    );
    assert_eq!(
        to_vsphere_bytes_per_second(f64::NAN, Some("kiloBytesPerSecond")),
        None
    );
    assert_eq!(to_vsphere_bytes_per_second(1.0, Some("percent")), None);

    assert_eq!(get_swap_rate_sample_count(None), 6);
    assert_eq!(get_swap_rate_sample_count(Some(0)), 6);
    assert_eq!(get_swap_rate_sample_count(Some(1)), 3);
    assert_eq!(get_swap_rate_sample_count(Some(100)), 15);

    assert_eq!(get_perf_batch_size(0), 1);
    assert_eq!(get_perf_batch_size(16), 16);
    assert_eq!(get_perf_batch_size(500), 1);

    let counter_names = HashMap::from([
        (10, "mem.swapoutRate.average".to_string()),
        (11, "mem.swapinRate.average".to_string()),
    ]);
    let counter_units = HashMap::from([
        (10, Some("kiloBytesPerSecond".to_string())),
        (11, Some("kiloBytesPerSecond".to_string())),
    ]);
    let perf = PerfEntityMetric {
        entity: MoRef {
            kind: "HostSystem".to_string(),
            value: "host-1".to_string(),
        },
        sample_info: vec![
            PerfSampleInfo {
                timestamp: "2026-01-01T00:00:00Z".to_string(),
                interval: 20,
            },
            PerfSampleInfo {
                timestamp: "2026-01-01T00:00:20Z".to_string(),
                interval: 20,
            },
        ],
        series: vec![
            PerfSeries {
                counter_id: 10,
                instance: "".to_string(),
                values: vec![-1, 2, 4], // ignores -1, avg of 2048 & 4096 = 3072
            },
            PerfSeries {
                counter_id: 10,
                instance: "specific-ignored".to_string(),
                values: vec![999],
            },
            PerfSeries {
                counter_id: 11,
                instance: "*".to_string(),
                values: vec![1],
            },
        ],
    };
    let rates = read_swap_rates(&perf, &counter_names, &counter_units).ok_or("rates")?;
    assert_eq!(rates.swap_out_bytes_per_second, Some(3072.0));
    assert_eq!(rates.swap_in_bytes_per_second, Some(1024.0));
    assert_eq!(rates.sampled_at.to_rfc3339(), "2026-01-01T00:00:20+00:00");

    // Empty / invalid sample_info returns None
    let no_ts = PerfEntityMetric {
        sample_info: vec![PerfSampleInfo {
            timestamp: "not-a-date".to_string(),
            interval: 20,
        }],
        ..perf.clone()
    };
    assert!(read_swap_rates(&no_ts, &counter_names, &counter_units).is_none());

    // parse_vsan_entity_metrics edge cases
    let valid_vsan = parse_xml(
        r#"<returnval>
            <entityRefId>cluster-domclient:uuid-1</entityRefId>
            <sampleInfo>2026-01-01 00:00:00,2026-01-01 00:05:00</sampleInfo>
            <value><metricId><label>iopsRead</label><metricsCollectInterval>300</metricsCollectInterval></metricId><values>10,20</values></value>
            <value><metricId><label></label></metricId><values>1,2</values></value>
            <value><metricId><label>badNum</label></metricId><values>1,bad</values></value>
            <value><metricId><label>wrongLen</label></metricId><values>1</values></value>
        </returnval>"#,
    )?;
    let (uuid, metrics) = parse_vsan_entity_metrics(&valid_vsan);
    assert_eq!(uuid.as_deref(), Some("uuid-1"));
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0].values, vec![10, 20]);

    let empty_sample = parse_xml("<returnval><entityRefId>x:y</entityRefId></returnval>")?;
    assert!(parse_vsan_entity_metrics(&empty_sample).1.is_empty());
    let bad_ts_vsan = parse_xml(
        "<returnval><entityRefId>x:y</entityRefId><sampleInfo>not-ts</sampleInfo></returnval>",
    )?;
    assert!(parse_vsan_entity_metrics(&bad_ts_vsan).1.is_empty());

    // get_inventory_path normal, cycle, and unreachable root
    let names = HashMap::from([
        ("dc-1".to_string(), "DC1".to_string()),
        ("f-1".to_string(), "host".to_string()),
        ("cyc-a".to_string(), "A".to_string()),
        ("cyc-b".to_string(), "B".to_string()),
        ("orphan".to_string(), "Orphan".to_string()),
    ]);
    let parents = HashMap::from([
        ("dc-1".to_string(), Some("group-d1".to_string())),
        ("f-1".to_string(), Some("dc-1".to_string())),
        ("cyc-a".to_string(), Some("cyc-b".to_string())),
        ("cyc-b".to_string(), Some("cyc-a".to_string())),
        ("orphan".to_string(), None),
    ]);
    assert_eq!(
        get_inventory_path("f-1", "group-d1", &names, &parents).as_deref(),
        Some("/DC1/host")
    );
    assert_eq!(
        get_inventory_path("cyc-a", "group-d1", &names, &parents),
        None
    );
    assert_eq!(
        get_inventory_path("orphan", "group-d1", &names, &parents),
        None
    );
    Ok(())
}

#[derive(Debug)]
struct FullInventoryMockTransport {
    perf_fail_once_missing: AtomicBool,
    perf_fail_generic: AtomicBool,
    vsan_fault_mode: Mutex<Option<&'static str>>,
    query_perf_calls: AtomicUsize,
}

impl FullInventoryMockTransport {
    fn new() -> Self {
        Self {
            perf_fail_once_missing: AtomicBool::new(true),
            perf_fail_generic: AtomicBool::new(false),
            vsan_fault_mode: Mutex::new(None),
            query_perf_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl VSphereTransport for FullInventoryMockTransport {
    async fn send(
        &self,
        req: VSphereHttpRequest,
    ) -> Result<VSphereHttpResponse, VSphereTransportError> {
        let body = req.body.as_deref().unwrap_or("");
        if req.path == "/sdk/vimServiceVersions.xml" {
            return Ok(VSphereHttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: "<namespaces><namespace><name>urn:vim25</name><version>8.0</version></namespace></namespaces>".to_string(),
            });
        }
        if body.contains("<RetrieveServiceContent") {
            return Ok(soap_ok(
                r#"<RetrieveServiceContentResponse><returnval>
                    <rootFolder type="Folder">group-d1</rootFolder>
                    <propertyCollector type="PropertyCollector">propertyCollector</propertyCollector>
                    <viewManager type="ViewManager">ViewManager</viewManager>
                    <sessionManager type="SessionManager">SessionManager</sessionManager>
                    <perfManager type="PerformanceManager">PerfMgr</perfManager>
                    <about><name>VMware vCenter Server</name><version>8.0.2</version><apiType>VirtualCenter</apiType></about>
                </returnval></RetrieveServiceContentResponse>"#,
            ));
        }
        if body.contains("<Login ") {
            let mut headers = BTreeMap::new();
            headers.insert(
                "set-cookie".to_string(),
                vec!["vmware_soap_session=\"sess-full\"; Path=/; HttpOnly".to_string()],
            );
            return Ok(VSphereHttpResponse {
                status: 200,
                headers,
                body: soap_envelope(
                    "<LoginResponse><returnval><key>k1</key></returnval></LoginResponse>",
                ),
            });
        }
        if body.contains("<CreateContainerView") {
            let view_id = if body.contains("<type>Datastore</type>") {
                "view-ds"
            } else if body.contains("<type>ClusterComputeResource</type>") {
                "view-vsan-cfg"
            } else if body.contains("<type>ComputeResource</type>")
                && !body.contains("<type>Folder</type>")
            {
                "view-compute"
            } else if body.contains("<type>HostSystem</type>") {
                "view-host"
            } else if body.contains("<type>ResourcePool</type>")
                && !body.contains("<type>Folder</type>")
            {
                "view-pool"
            } else if body.contains("<type>VirtualMachine</type>") {
                "view-vm"
            } else {
                "view-root"
            };
            return Ok(soap_ok(&format!(
                r#"<CreateContainerViewResponse><returnval type="ContainerView">{view_id}</returnval></CreateContainerViewResponse>"#
            )));
        }
        if body.contains("<DestroyView") {
            return Ok(soap_ok("<DestroyViewResponse/>"));
        }
        if body.contains("<ContinueRetrievePropertiesEx") {
            return Ok(soap_ok(
                r#"<ContinueRetrievePropertiesExResponse><returnval>
                    <objects>
                        <obj type="HostSystem">host-2</obj>
                        <propSet><name>name</name><val>esxi-02</val></propSet>
                        <propSet><name>runtime.powerState</name><val>poweredOn</val></propSet>
                        <propSet><name>parent</name><val type="ClusterComputeResource">domain-c1</val></propSet>
                        <missingSet><path>summary.hardware.cpuMhz</path><fault><fault xsi:type="NoPermission"/></fault></missingSet>
                    </objects>
                </returnval></ContinueRetrievePropertiesExResponse>"#,
            ));
        }
        if body.contains("<RetrievePropertiesEx") {
            if body.contains("<type>PerformanceManager</type>") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="PerformanceManager">PerfMgr</obj>
                            <propSet><name>perfCounter</name><val>
                                <PerfCounterInfo><key>1</key><groupInfo><key>net</key></groupInfo><nameInfo><key>bytesTx</key></nameInfo><rollupType>average</rollupType><unitInfo><key>kiloBytesPerSecond</key></unitInfo></PerfCounterInfo>
                                <PerfCounterInfo><key>2</key><groupInfo><key>mem</key></groupInfo><nameInfo><key>swapoutRate</key></nameInfo><rollupType>average</rollupType><unitInfo><key>kiloBytesPerSecond</key></unitInfo></PerfCounterInfo>
                                <PerfCounterInfo><key>3</key><groupInfo><key>mem</key></groupInfo><nameInfo><key>swapinRate</key></nameInfo><rollupType>average</rollupType><unitInfo><key>kiloBytesPerSecond</key></unitInfo></PerfCounterInfo>
                                <PerfCounterInfo><key>bad</key></PerfCounterInfo>
                            </val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-root") && body.contains("<type>Folder</type>") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="Folder">group-h1</obj>
                            <propSet><name>name</name><val>host</val></propSet>
                            <propSet><name>parent</name><val type="Datacenter">datacenter-1</val></propSet>
                        </objects>
                        <objects>
                            <obj type="Folder">group-v1</obj>
                            <propSet><name>name</name><val>vm</val></propSet>
                            <propSet><name>parent</name><val type="Datacenter">datacenter-1</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-root") && body.contains("<type>Datacenter</type>") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="Datacenter">datacenter-1</obj>
                            <propSet><name>name</name><val>DC1</val></propSet>
                            <propSet><name>parent</name><val type="Folder">group-d1</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-root") && body.contains("<type>ComputeResource</type>") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="ClusterComputeResource">domain-c1</obj>
                            <propSet><name>name</name><val>Cluster1</val></propSet>
                            <propSet><name>parent</name><val type="Folder">group-h1</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-root") && body.contains("<type>ResourcePool</type>") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="ResourcePool">resgroup-1</obj>
                            <propSet><name>name</name><val>Resources</val></propSet>
                            <propSet><name>parent</name><val type="ClusterComputeResource">domain-c1</val></propSet>
                        </objects>
                        <objects>
                            <obj type="VirtualApp">vapp-1</obj>
                            <propSet><name>name</name><val>OuterApp</val></propSet>
                        </objects>
                        <objects>
                            <obj type="VirtualApp">vapp-2</obj>
                            <propSet><name>name</name><val>InnerApp</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-root") && body.contains("<type>VirtualApp</type>") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="VirtualApp">vapp-1</obj>
                            <propSet><name>parentFolder</name><val type="Folder">group-v1</val></propSet>
                        </objects>
                        <objects>
                            <obj type="VirtualApp">vapp-2</obj>
                            <propSet><name>parentVApp</name><val type="VirtualApp">vapp-1</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-ds") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="Datastore">ds-1</obj>
                            <propSet><name>name</name><val>DS1</val></propSet>
                            <propSet><name>summary.capacity</name><val>10000</val></propSet>
                            <propSet><name>summary.freeSpace</name><val>4000</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-compute") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="ClusterComputeResource">domain-c1</obj>
                            <propSet><name>name</name><val>Cluster1</val></propSet>
                            <propSet><name>host</name><val><ManagedObjectReference type="HostSystem">host-1</ManagedObjectReference><ManagedObjectReference type="HostSystem">host-2</ManagedObjectReference></val></propSet>
                            <propSet><name>summary</name><val><totalCpu>32000</totalCpu><totalMemory>68719476736</totalMemory><effectiveCpu>30000</effectiveCpu><effectiveMemory>64000</effectiveMemory><numHosts>2</numHosts><numEffectiveHosts>2</numEffectiveHosts><overallStatus>green</overallStatus></val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-host") {
                // Return token to exercise ContinueRetrievePropertiesEx pagination!
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <token>page-2</token>
                        <objects>
                            <obj type="HostSystem">host-1</obj>
                            <propSet><name>name</name><val>esxi-01</val></propSet>
                            <propSet><name>runtime.powerState</name><val>poweredOn</val></propSet>
                            <propSet><name>summary.hardware.memorySize</name><val>34359738368</val></propSet>
                            <propSet><name>summary.hardware.numCpuCores</name><val>8</val></propSet>
                            <propSet><name>summary.hardware.cpuMhz</name><val>2400</val></propSet>
                            <propSet><name>config.vsanHostConfig.clusterInfo.nodeUuid</name><val>host-vsan-1</val></propSet>
                            <propSet><name>summary.quickStats.overallMemoryUsage</name><val>4096</val></propSet>
                            <propSet><name>summary.quickStats.overallCpuUsage</name><val>2000</val></propSet>
                            <propSet><name>summary.overallStatus</name><val>green</val></propSet>
                            <propSet><name>vm</name><val><ManagedObjectReference type="VirtualMachine">vm-1</ManagedObjectReference></val></propSet>
                            <propSet><name>parent</name><val type="ClusterComputeResource">domain-c1</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-pool") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="ResourcePool">resgroup-1</obj>
                            <propSet><name>name</name><val>Resources</val></propSet>
                            <propSet><name>owner</name><val type="ClusterComputeResource">domain-c1</val></propSet>
                            <propSet><name>summary.config.cpuAllocation.shares.shares</name><val>4000</val></propSet>
                            <propSet><name>summary.config.memoryAllocation.shares.shares</name><val>8000</val></propSet>
                            <propSet><name>summary.quickStats</name><val><overallCpuUsage>500</overallCpuUsage><guestMemoryUsage>1024</guestMemoryUsage></val></propSet>
                        </objects>
                        <objects>
                            <obj type="VirtualApp">vapp-1</obj>
                            <propSet><name>name</name><val>OuterApp</val></propSet>
                            <propSet><name>owner</name><val type="ClusterComputeResource">domain-c1</val></propSet>
                        </objects>
                        <objects>
                            <obj type="VirtualApp">vapp-2</obj>
                            <propSet><name>name</name><val>InnerApp</val></propSet>
                            <propSet><name>owner</name><val type="ClusterComputeResource">domain-c1</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-vm") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="VirtualMachine">vm-1</obj>
                            <propSet><name>name</name><val>app-1</val></propSet>
                            <propSet><name>config.hardware.numCPU</name><val>2</val></propSet>
                            <propSet><name>config.instanceUuid</name><val>vm-uuid-1</val></propSet>
                            <propSet><name>config.template</name><val>false</val></propSet>
                            <propSet><name>runtime.powerState</name><val>poweredOn</val></propSet>
                            <propSet><name>summary.storage.committed</name><val>5000</val></propSet>
                            <propSet><name>summary.storage.uncommitted</name><val>5000</val></propSet>
                            <propSet><name>summary.runtime.host</name><val type="HostSystem">host-1</val></propSet>
                            <propSet><name>resourcePool</name><val type="VirtualApp">vapp-2</val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
            if body.contains("view-vsan-cfg") {
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse><returnval>
                        <objects>
                            <obj type="ClusterComputeResource">domain-c1</obj>
                            <propSet><name>configurationEx</name><val>
                                <vsanConfigInfo><enabled>true</enabled><defaultConfig><uuid>vsan-c1</uuid></defaultConfig></vsanConfigInfo>
                            </val></propSet>
                        </objects>
                    </returnval></RetrievePropertiesExResponse>"#,
                ));
            }
        }
        if body.contains("<QueryPerf ") {
            let call_n = self.query_perf_calls.fetch_add(1, Ordering::SeqCst);
            if call_n == 0 && self.perf_fail_once_missing.swap(false, Ordering::SeqCst) {
                // First batch call triggers ManagedObjectNotFound for host-2 -> retry drops host-2!
                return Ok(soap_fault_with_obj(
                    "ManagedObjectNotFound",
                    "host-2 gone",
                    Some(("HostSystem", "host-2")),
                ));
            }
            if call_n == 1 && body.contains("vm-1") {
                // Missing ref NOT in batch -> falls through to per-entity loop!
                return Ok(soap_fault_with_obj(
                    "ManagedObjectNotFound",
                    "ghost gone",
                    Some(("VirtualMachine", "vm-ghost")),
                ));
            }
            if self.perf_fail_generic.load(Ordering::SeqCst) {
                if body.contains("host-1") && body.contains("host-2") {
                    return Ok(soap_fault_with_obj("RuntimeFault", "batch err", None));
                }
                if body.contains("host-2") {
                    return Ok(soap_fault_with_obj("RuntimeFault", "single err", None));
                }
            }
            let entity_xml = if body.contains("vm-1") {
                r#"<entity type="VirtualMachine">vm-1</entity>"#
            } else {
                r#"<entity type="HostSystem">host-1</entity>"#
            };
            return Ok(soap_ok(&format!(
                r#"<QueryPerfResponse><returnval>
                    {entity_xml}
                    <sampleInfo><interval>20</interval><timestamp>2026-01-01T00:00:20Z</timestamp></sampleInfo>
                    <value><id><counterId>1</counterId><instance>vmnic0</instance></id><value>120</value></value>
                    <value><id><counterId>2</counterId><instance></instance></id><value>10</value></value>
                    <value><id><counterId>3</counterId><instance></instance></id><value>5</value></value>
                </returnval></QueryPerfResponse>"#
            )));
        }
        if req.path == "/vsanHealth" && body.contains("<VsanPerfQueryPerf") {
            if let Some(fault) = *self.vsan_fault_mode.lock() {
                return Ok(soap_fault_with_obj(fault, "vsan err", None));
            }
            let (prefix, uuid, label) = if body.contains("cluster-domclient:*") {
                ("cluster-domclient", "vsan-c1", "iopsRead")
            } else if body.contains("host-domclient:*") {
                ("host-domclient", "host-vsan-1", "clientCacheHitRate")
            } else {
                ("virtual-machine", "vm-uuid-1", "latencyRead")
            };
            return Ok(soap_ok(&format!(
                r#"<VsanPerfQueryPerfResponse><returnval>
                    <entityRefId>{prefix}:{uuid}</entityRefId>
                    <sampleInfo>2026-01-01 00:00:00</sampleInfo>
                    <value><metricId><label>{label}</label><metricsCollectInterval>300</metricsCollectInterval></metricId><values>42</values></value>
                </returnval></VsanPerfQueryPerfResponse>"#
            )));
        }
        Ok(soap_ok("<LogoutResponse/>"))
    }
}

#[tokio::test]
async fn collect_vmware_inventory_exercises_pagination_vapp_perf_retry_and_vsan() -> TestResult {
    let transport = Arc::new(FullInventoryMockTransport::new());
    let mut client = VSphereSoapClient::new(transport.clone(), "probe/1".to_string(), None);
    client.negotiate_version().await?;
    client.retrieve_service_content().await?;
    client.login("admin", "secret").await?;

    let snap = collect_vmware_inventory(
        &mut client,
        VMwareInventoryCollectorOptions {
            collect_vsan: true,
            swap_rate_sample_count: 3,
            collected_at: ts(1_700_000_000),
        },
    )
    .await?;

    assert_eq!(snap.datacenters.len(), 1);
    let dc = &snap.datacenters[0];
    assert_eq!(dc.hosts.len(), 2); // came from 2 pages (RetrievePropertiesEx + ContinueRetrievePropertiesEx)
    assert_eq!(
        dc.resource_pools
            .get("vapp-2")
            .and_then(|v| v.inventory_path.as_deref()),
        Some("/DC1/vm/OuterApp/InnerApp")
    );
    assert!(dc.host_perf.contains_key("host-1"));
    assert!(dc.host_swap_rates.contains_key("host-1"));
    assert!(dc.vm_swap_rates.contains_key("vm-1"));
    assert!(dc.vsan.clusters_by_uuid.contains_key("vsan-c1"));
    assert!(dc.vsan.hosts_by_uuid.contains_key("host-vsan-1"));
    assert!(dc.vsan.vms_by_uuid.contains_key("vm-uuid-1"));

    // Second run with generic QueryPerf batch failure (falls back to per-entity) and vSAN RuntimeFault warning
    transport.perf_fail_generic.store(true, Ordering::SeqCst);
    *transport.vsan_fault_mode.lock() = Some("RuntimeFault");
    let snap2 = collect_vmware_inventory(
        &mut client,
        VMwareInventoryCollectorOptions {
            collect_vsan: true,
            swap_rate_sample_count: 1,
            collected_at: ts(1_700_000_000),
        },
    )
    .await?;
    assert!(snap2
        .warnings
        .iter()
        .any(|w| w.contains("vSAN performance of cluster Cluster1")));

    // Third run with vSAN NotSupported fault (silently suppressed, no vSAN warning)
    *transport.vsan_fault_mode.lock() = Some("NotSupported");
    let snap3 = collect_vmware_inventory(
        &mut client,
        VMwareInventoryCollectorOptions {
            collect_vsan: true,
            swap_rate_sample_count: 1,
            collected_at: ts(1_700_000_000),
        },
    )
    .await?;
    assert!(!snap3
        .warnings
        .iter()
        .any(|w| w.contains("vSAN performance of cluster")));

    client.logout().await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. vmware/soap.rs session cache, fault parsing & SOAP error paths
// ---------------------------------------------------------------------------

#[test]
fn soap_session_cache_eviction_expiry_and_helpers() -> TestResult {
    let cache = VSphereSessionCache::new();
    assert!(cache.is_empty());

    let t0 = Instant::now();
    cache.set_at("k1".to_string(), "c1".to_string(), t0);
    assert_eq!(cache.len(), 1);
    assert_eq!(
        cache.get_at("k1", t0 + Duration::from_secs(60)).as_deref(),
        Some("c1")
    );
    // Expired after SESSION_IDLE_TIMEOUT
    assert_eq!(
        cache.get_at("k1", t0 + SESSION_IDLE_TIMEOUT + Duration::from_secs(1)),
        None
    );
    assert!(cache.is_empty());

    // Eviction above MAX_CACHED_SESSIONS
    for i in 0..=MAX_CACHED_SESSIONS {
        cache.set_at(format!("k-{i}"), format!("c-{i}"), t0);
    }
    assert_eq!(cache.len(), MAX_CACHED_SESSIONS);
    assert_eq!(cache.get_at("k-0", t0), None);
    assert_eq!(
        cache
            .get_at(&format!("k-{MAX_CACHED_SESSIONS}"), t0)
            .as_deref(),
        Some(format!("c-{MAX_CACHED_SESSIONS}").as_str())
    );
    cache.forget(&format!("k-{MAX_CACHED_SESSIONS}"));
    assert_eq!(cache.len(), MAX_CACHED_SESSIONS - 1);

    // read_session_cookie & read_moref & moref_xml
    assert_eq!(
        read_session_cookie(&[
            "other=1".to_string(),
            "malformed".to_string(),
            "vmware_soap_session=".to_string(),
            "vmware_soap_session=\"abc\"; Path=/".to_string(),
        ])
        .as_deref(),
        Some("\"abc\"")
    );
    assert_eq!(read_session_cookie(&[]), None);

    let mr = MoRef {
        kind: "HostSystem".to_string(),
        value: "host-1".to_string(),
    };
    assert_eq!(
        moref_xml("_this", &mr),
        r#"<_this type="HostSystem">host-1</_this>"#
    );
    assert_eq!(read_moref(None), None);
    let empty_mr = parse_xml(r#"<obj type="HostSystem">   </obj>"#)?;
    assert_eq!(read_moref(Some(&empty_mr)), None);

    // read_soap_fault branches
    let f_not_auth =
        parse_xml("<Fault><faultstring>The session is not authenticated.</faultstring></Fault>")?;
    assert!(matches!(
        read_soap_fault(&f_not_auth),
        VSphereSoapError::Fault { ref fault_type, .. } if fault_type == "NotAuthenticated"
    ));
    let f_generic = parse_xml("<Fault><faultstring>boom</faultstring></Fault>")?;
    assert!(matches!(
        read_soap_fault(&f_generic),
        VSphereSoapError::Fault { ref fault_type, .. } if fault_type == "Fault"
    ));
    let f_tag_strip = parse_xml(
        r#"<Fault><faultstring>err</faultstring><detail><InvalidLoginFault><obj type="SessionManager">sm</obj></InvalidLoginFault></detail></Fault>"#,
    )?;
    assert!(matches!(
        read_soap_fault(&f_tag_strip),
        VSphereSoapError::Fault { ref fault_type, object_ref: Some(_), .. } if fault_type == "InvalidLogin"
    ));
    Ok(())
}

#[derive(Debug)]
struct ScriptedSoapTransport {
    responses: Mutex<Vec<VSphereHttpResponse>>,
}

#[async_trait]
impl VSphereTransport for ScriptedSoapTransport {
    async fn send(
        &self,
        _req: VSphereHttpRequest,
    ) -> Result<VSphereHttpResponse, VSphereTransportError> {
        let mut q = self.responses.lock();
        if q.is_empty() {
            return Err(VSphereTransportError::ConnectionRefused(
                "empty".to_string(),
            ));
        }
        Ok(q.remove(0))
    }
}

#[tokio::test]
async fn soap_client_error_branches_and_edge_cases() -> TestResult {
    let mk_client = |responses: Vec<VSphereHttpResponse>| {
        VSphereSoapClient::new(
            Arc::new(ScriptedSoapTransport {
                responses: Mutex::new(responses),
            }),
            "probe/1".to_string(),
            None,
        )
    };

    // service_content before retrieve
    let mut c = mk_client(vec![]);
    assert!(matches!(
        c.service_content(),
        Err(VSphereSoapError::Internal(_))
    ));
    // logout without service_content is a clean no-op
    c.logout().await?;

    // negotiate_version: non-200, non-XML, missing vim25
    let mut c = mk_client(vec![
        VSphereHttpResponse {
            status: 404,
            headers: BTreeMap::new(),
            body: "not found".to_string(),
        },
        VSphereHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: "<not-closed".to_string(),
        },
        VSphereHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: "<namespaces><namespace><name>urn:other</name><version>1</version></namespace></namespaces>".to_string(),
        },
    ]);
    assert!(matches!(
        c.negotiate_version().await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    assert!(matches!(
        c.negotiate_version().await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    assert!(matches!(
        c.negotiate_version().await,
        Err(VSphereSoapError::NotVSphere(_))
    ));

    // call_once non-XML, non-Envelope, missing Body, missing Response tag
    let mut c = mk_client(vec![
        VSphereHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: "plain text".to_string(),
        },
        VSphereHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: "<NotEnvelope><Body/></NotEnvelope>".to_string(),
        },
        VSphereHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: "<Envelope><NoBody/></Envelope>".to_string(),
        },
        soap_ok("<WrongResponse/>"),
        // RetrieveServiceContent missing rootFolder
        soap_ok("<RetrieveServiceContentResponse><returnval/></RetrieveServiceContentResponse>"),
        // Valid RetrieveServiceContent without perfManager
        soap_ok(
            r#"<RetrieveServiceContentResponse><returnval>
                <rootFolder type="Folder">f1</rootFolder>
                <propertyCollector type="PropertyCollector">pc1</propertyCollector>
                <viewManager type="ViewManager">vm1</viewManager>
                <sessionManager type="SessionManager">sm1</sessionManager>
            </returnval></RetrieveServiceContentResponse>"#,
        ),
        // Login without Set-Cookie -> NotVSphere
        soap_ok("<LoginResponse/>"),
        // CreateContainerView without returnval -> NotVSphere
        soap_ok("<CreateContainerViewResponse/>"),
    ]);
    assert!(matches!(
        c.retrieve_service_content().await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    assert!(matches!(
        c.retrieve_service_content().await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    assert!(matches!(
        c.retrieve_service_content().await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    assert!(matches!(
        c.retrieve_service_content().await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    assert!(matches!(
        c.retrieve_service_content().await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    let sc = c.retrieve_service_content().await?;
    assert!(sc.perf_manager.is_none());
    // logout without cookie is a no-op
    c.logout().await?;
    // get_perf_counters & query_perf when perf_manager is None return empty
    assert!(c.get_perf_counters().await?.is_empty());
    assert!(c.get_perf_counters().await?.is_empty()); // cached path
    assert!(c
        .query_perf(&[PerfQuery {
            entity: sc.root_folder.clone(),
            counter_ids: vec![1],
            interval_id: 20,
            max_sample: 1,
        }])
        .await?
        .is_empty());
    // Login returning no cookie
    assert!(matches!(
        c.login("u", "p").await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    // CreateContainerView returning no returnval
    assert!(matches!(
        c.create_container_view(&sc.root_folder, &["Datacenter"])
            .await,
        Err(VSphereSoapError::NotVSphere(_))
    ));
    Ok(())
}

// ---------------------------------------------------------------------------
// 4. vmware/tls.rs, vmware/mod.rs error classification, deps & vmware/xml.rs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tls_helpers_and_transport_error_paths() -> TestResult {
    // resolve_vcenter_addresses SSRF & RFC1918 & DNS not found
    assert!(matches!(
        resolve_vcenter_addresses("", 443).await,
        Err(VSphereTransportError::AddressNotAllowed(_))
    ));
    assert!(matches!(
        resolve_vcenter_addresses("127.0.0.1", 443).await,
        Err(VSphereTransportError::AddressNotAllowed(_))
    ));
    assert!(matches!(
        resolve_vcenter_addresses("169.254.169.254", 443).await,
        Err(VSphereTransportError::AddressNotAllowed(_))
    ));
    let lan = resolve_vcenter_addresses("10.1.2.3", 443).await?;
    assert_eq!(lan, vec![IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3))]);
    assert!(matches!(
        resolve_vcenter_addresses("definitely-nonexistent.invalid", 443).await,
        Err(VSphereTransportError::AddressNotFound(_))
    ));

    // judge_peer_certificate branches
    assert!(judge_peer_certificate("vc.lab", b"der", true, None, None).is_ok());
    assert!(matches!(
        judge_peer_certificate("vc.lab", b"", false, Some("no cert"), None),
        Err(VSphereTransportError::CertificateUntrusted { ref message, .. })
            if message.contains("presented no certificate")
    ));
    let sample_der = b"sample-untrusted-der-bytes";
    let fp = sha256_fingerprint_der(sample_der);
    assert!(matches!(
        judge_peer_certificate("vc.lab", sample_der, false, Some("self-signed"), None),
        Err(VSphereTransportError::CertificateUntrusted { ref message, .. })
            if message.contains("an unnamed subject") && message.contains(&fp)
    ));
    assert!(
        judge_peer_certificate("vc.lab", sample_der, false, Some("self-signed"), Some(&fp)).is_ok()
    );
    let wrong_fp = "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99";
    assert!(matches!(
        judge_peer_certificate("vc.lab", sample_der, true, None, Some(wrong_fp)),
        Err(VSphereTransportError::CertificateChanged { ref message, .. })
            if message.contains("different certificate")
    ));

    // VSphereHttpTransport Debug + with_limits + ConnectionRefused on closed port
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let unused_port = listener.local_addr()?.port();
    drop(listener);
    let transport = VSphereHttpTransport::new(
        "127.0.0.1".to_string(),
        unused_port,
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        None,
        crate::trusted_ca::TrustedCas::default(),
    )
    .with_limits(Duration::from_secs(2), Duration::from_secs(2), 1024);
    assert!(format!("{transport:?}").contains("VSphereHttpTransport"));
    let err = transport
        .send(VSphereHttpRequest {
            method: "GET".to_string(),
            path: "/sdk/vimServiceVersions.xml".to_string(),
            headers: BTreeMap::new(),
            body: None,
        })
        .await;
    assert!(matches!(
        err,
        Err(VSphereTransportError::ConnectionRefused(_))
    ));
    Ok(())
}

#[tokio::test]
async fn classify_vmware_error_covers_every_variant_and_collector_edge_cases() {
    let cert = Box::new(VMwarePresentedCertificate {
        fingerprint256: "AA:BB".to_string(),
        subject: "CN=vc".to_string(),
        issuer: "CN=ca".to_string(),
        valid_from: None,
        valid_to: None,
        subject_alt_name: None,
        is_self_signed: true,
        verification_error: Some("self-signed".to_string()),
    });

    let cases: Vec<(VMwareCollectorError, VMwareCollectionErrorCode)> = vec![
        (
            VMwareCollectorError::Decision {
                code: VMwareCollectionErrorCode::PayloadTooLarge,
                message: "too large".to_string(),
            },
            VMwareCollectionErrorCode::PayloadTooLarge,
        ),
        (
            VMwareCollectorError::Soap(VSphereSoapError::Fault {
                fault_type: "InvalidLogin".to_string(),
                fault_string: "bad pw".to_string(),
                object_ref: None,
            }),
            VMwareCollectionErrorCode::InvalidLogin,
        ),
        (
            VMwareCollectorError::Soap(VSphereSoapError::Fault {
                fault_type: "NotAuthenticated".to_string(),
                fault_string: "".to_string(),
                object_ref: None,
            }),
            VMwareCollectionErrorCode::InvalidLogin,
        ),
        (
            VMwareCollectorError::Soap(VSphereSoapError::Fault {
                fault_type: "NoPermission".to_string(),
                fault_string: "denied".to_string(),
                object_ref: None,
            }),
            VMwareCollectionErrorCode::NoPermission,
        ),
        (
            VMwareCollectorError::Soap(VSphereSoapError::Fault {
                fault_type: "RuntimeFault".to_string(),
                fault_string: "".to_string(),
                object_ref: None,
            }),
            VMwareCollectionErrorCode::ApiError,
        ),
        (
            VMwareCollectorError::Soap(VSphereSoapError::Fault {
                fault_type: "RuntimeFault".to_string(),
                fault_string: "disk full".to_string(),
                object_ref: None,
            }),
            VMwareCollectionErrorCode::ApiError,
        ),
        (
            VMwareCollectorError::Soap(VSphereSoapError::NotVSphere("not soap".to_string())),
            VMwareCollectionErrorCode::NotVSphere,
        ),
        (
            VMwareCollectorError::Soap(VSphereSoapError::Xml(XmlParseError("bad xml".to_string()))),
            VMwareCollectionErrorCode::NotVSphere,
        ),
        (
            VMwareCollectorError::Soap(VSphereSoapError::Internal("oops".to_string())),
            VMwareCollectionErrorCode::Internal,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::CertificateUntrusted {
                message: "untrusted".to_string(),
                cert: cert.clone(),
            }),
            VMwareCollectionErrorCode::UntrustedCertificate,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::CertificateChanged {
                message: "changed".to_string(),
                cert,
            }),
            VMwareCollectionErrorCode::CertificateChanged,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::AddressNotFound(
                "dns".to_string(),
            )),
            VMwareCollectionErrorCode::AddressNotFound,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::AddressNotAllowed(
                "ssrf".to_string(),
            )),
            VMwareCollectionErrorCode::AddressNotAllowed,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::ConnectionRefused(
                "refused".to_string(),
            )),
            VMwareCollectionErrorCode::ConnectionRefused,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::ConnectionTimedOut(
                "timed out".to_string(),
            )),
            VMwareCollectionErrorCode::ConnectionTimedOut,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::ConnectionFailed {
                code: "ECONNRESET",
                message: "reset".to_string(),
            }),
            VMwareCollectionErrorCode::ConnectionFailed,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::TlsFailed(
                "The secure connection failed".to_string(),
            )),
            VMwareCollectionErrorCode::TlsFailed,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::TlsFailed(
                "handshake alert".to_string(),
            )),
            VMwareCollectionErrorCode::TlsFailed,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::RequestTimedOut(
                "req timeout".to_string(),
            )),
            VMwareCollectionErrorCode::TimedOut,
        ),
        (
            VMwareCollectorError::Transport(VSphereTransportError::ResponseTooLarge(
                "too big".to_string(),
            )),
            VMwareCollectionErrorCode::ApiError,
        ),
    ];

    for (err, expected) in cases {
        let classified = classify_vmware_error(&err, "vc.lab", 443, "ro@vsphere.local");
        assert_eq!(classified.code, expected);
        assert!(!classified.message.is_empty());
    }

    // Debug redacts passwords
    let job = VMwareCollectionJob {
        vmware_vcenter_id: "vc-1".to_string(),
        vcenter_name: "Prod".to_string(),
        vcenter_url: "http://not-https.example".to_string(),
        username: "ro@vsphere.local".to_string(),
        password: "super-secret-password".to_string(),
        trusted_certificate_fingerprint: None,
        collection_interval_in_minutes: 5,
        settings_version: 1,
    };
    let job_dbg = format!("{job:?}");
    assert!(!job_dbg.contains("super-secret-password"));
    assert!(job_dbg.contains("[REDACTED]"));

    let test_job = VMwareConnectionTestJob {
        vmware_vcenter_connection_test_id: "t-1".to_string(),
        vcenter_url: "http://not-https.example".to_string(),
        username: "ro".to_string(),
        password: "super-secret-password".to_string(),
        trusted_certificate_fingerprint: None,
    };
    assert!(!format!("{test_job:?}").contains("super-secret-password"));

    let deps = VMwareCollectorDeps::production(
        crate::trusted_ca::TrustedCas::default(),
        "18.8.0".to_string(),
    );
    assert!(format!("{deps:?}").contains("VMwareCollectorDeps"));

    // Invalid address on collect & test
    let sessions = VSphereSessionCache::new();
    let rep = VMwareCollector::collect_with_deps(&job, &sessions, &deps).await;
    assert_eq!(
        rep.error_code,
        Some(VMwareCollectionErrorCode::InvalidAddress)
    );

    let trep = VMwareCollector::test_with_deps(&test_job, &deps).await;
    assert_eq!(
        trep.error_code,
        Some(VMwareCollectionErrorCode::InvalidAddress)
    );

    // PayloadTooLarge and TimedOut on collect_with_deps & test_with_deps
    let transport = Arc::new(FullInventoryMockTransport::new());
    let mut small_deps = VMwareCollectorDeps {
        resolve: Arc::new(|_, _| {
            Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) })
        }),
        create_transport: Arc::new(move |_, _, _| transport.clone()),
        now: Arc::new(|| ts(1_700_000_000)),
        scope_version: "18.8.0".to_string(),
        collect_vsan: true,
        max_payload_bytes: 10, // force PayloadTooLarge!
        collection_timeout: Some(Duration::from_secs(10)),
        test_timeout: Some(Duration::from_secs(10)),
    };
    let valid_job = VMwareCollectionJob {
        vcenter_url: "https://vc.lab".to_string(),
        ..job.clone()
    };
    let too_large = VMwareCollector::collect_with_deps(&valid_job, &sessions, &small_deps).await;
    assert_eq!(
        too_large.error_code,
        Some(VMwareCollectionErrorCode::PayloadTooLarge)
    );

    // Slow transport -> TimedOut for both collect and test
    #[derive(Debug)]
    struct SlowTransport;
    #[async_trait]
    impl VSphereTransport for SlowTransport {
        async fn send(
            &self,
            _req: VSphereHttpRequest,
        ) -> Result<VSphereHttpResponse, VSphereTransportError> {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(soap_ok("<ok/>"))
        }
    }
    small_deps.create_transport = Arc::new(|_, _, _| Arc::new(SlowTransport));
    small_deps.collection_timeout = Some(Duration::from_millis(20));
    small_deps.test_timeout = Some(Duration::from_millis(20));
    let timed_out = VMwareCollector::collect_with_deps(&valid_job, &sessions, &small_deps).await;
    assert_eq!(
        timed_out.error_code,
        Some(VMwareCollectionErrorCode::TimedOut)
    );
    let valid_test = VMwareConnectionTestJob {
        vcenter_url: "https://vc.lab".to_string(),
        ..test_job
    };
    let test_timed_out = VMwareCollector::test_with_deps(&valid_test, &small_deps).await;
    assert_eq!(
        test_timed_out.error_code,
        Some(VMwareCollectionErrorCode::TimedOut)
    );
}

#[test]
fn xml_parser_edge_cases_and_entity_decoding() -> TestResult {
    assert_eq!(local_name("ns:Tag"), "Tag");
    assert_eq!(local_name("Tag"), "Tag");

    // Entities: named, hex, decimal, unknown, unterminated, >12 chars before semicolon
    assert_eq!(
        decode_xml_entities("plain &lt;&gt;&amp;&quot;&apos; &#65; &#x42; &#X43; &unknown; &unterminated &too_long_entity_name;"),
        "plain <>&\"' A B C &unknown; &unterminated &too_long_entity_name;"
    );

    // BOM + single-quoted attribute with '>' inside + attribute without value
    let doc = parse_xml("\u{feff}<root a='x>y' flag b=\"1\">hi</root>trailing")?;
    assert_eq!(doc.attributes.get("a").map(String::as_str), Some("x>y"));
    assert_eq!(doc.attributes.get("b").map(String::as_str), Some("1"));
    assert_eq!(doc.text, "hi");
    assert_eq!(doc.xsi_type(), None);

    // Every error path in parse_xml_with_limits
    for bad in [
        "<?xml unclosed",
        "<!-- unclosed comment",
        "<root><![CDATA[unclosed",
        "<root></root",
        "<root></other>",
        "</orphan>",
        "<root unclosed",
        "< >",
        "<root attr=unquoted/>",
        "<root attr=\"unclosed/>",
        "<root><child></root>",
        "   ",
    ] {
        assert!(parse_xml(bad).is_err(), "expected error for {bad:?}");
    }
    assert!(parse_xml_with_limits(
        "<root>123456</root>",
        XmlLimits {
            max_length: 5,
            max_depth: 10,
            max_elements: 10,
        }
    )
    .is_err());
    Ok(())
}

#[tokio::test]
async fn vmware_b7_covers_production_deps_and_top_level_collect_test_dispatch() -> TestResult {
    let prod_deps = VMwareCollectorDeps::production(
        crate::trusted_ca::TrustedCas::default(),
        "18.8.0".to_string(),
    );
    assert!(format!("{prod_deps:?}").contains("VMwareCollectorDeps"));
    let sessions = crate::vmware::soap::VSphereSessionCache::default();
    let bad_vc_job = VMwareCollectionJob {
        vmware_vcenter_id: "vc-b7".into(),
        vcenter_name: "VC".into(),
        vcenter_url: "https://127.0.0.1".into(),
        username: "u".into(),
        password: "p".into(),
        trusted_certificate_fingerprint: None,
        collection_interval_in_minutes: 5,
        settings_version: 1,
    };
    let rep = VMwareCollector::collect(
        &bad_vc_job,
        &sessions,
        crate::trusted_ca::TrustedCas::default(),
        "18.8.0",
    )
    .await;
    assert_eq!(rep.status, "Failed");
    let bad_vc_test = VMwareConnectionTestJob {
        vmware_vcenter_connection_test_id: "vct-b7".into(),
        vcenter_url: "https://127.0.0.1".into(),
        username: "u".into(),
        password: "p".into(),
        trusted_certificate_fingerprint: None,
    };
    let trep = VMwareCollector::test(
        &bad_vc_test,
        crate::trusted_ca::TrustedCas::default(),
        "18.8.0",
    )
    .await;
    assert_eq!(trep.status, "Failed");
    Ok(())
}

#[test]
fn a_vcenters_answer_is_read_once_from_start_to_end() {
    assert_eq!(
        decode_xml_entities("&#x00010FFFF;&#x000010FFFF; & ;&lt"),
        "\u{10FFFF}&#x000010FFFF; & ;&lt"
    );
    let answer = "&".repeat(8 << 20);
    assert!(decode_xml_entities(&answer) == answer);
}
