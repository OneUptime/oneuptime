//! The columns of each list: those that Node's agent printed on a real cloud, and of rows made
//! up for what that cloud did not have (Node's `OpenStackExecutor.test.ts`).

use super::super::fake_cloud::{answer, settings, FakeCloud};
use super::*;
use ou_config::js_json;
use std::path::PathBuf;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a real cloud's APIs answered, and what Node's agent printed there.
const RECORDINGS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../packages/Common/Tests/Fixtures/OpenStack"
);

/// Which of the recorded answers is that of a path.
const ANSWERS: [(&str, &str); 23] = [
    ("/compute/v2.1/servers/detail", "nova-servers"),
    ("/compute/v2.1/os-services", "nova-services"),
    ("/compute/v2.1/os-hypervisors/detail", "nova-hypervisors"),
    ("/compute/v2.1/os-availability-zone/detail", "nova-azs"),
    ("/compute/v2.1/flavors/detail", "nova-flavors"),
    ("/placement/resource_providers", "placement-providers"),
    ("/networking/v2.0/agents", "neutron-agents"),
    ("/networking/v2.0/networks", "neutron-networks"),
    ("/networking/v2.0/subnets", "neutron-subnets"),
    ("/networking/v2.0/routers", "neutron-routers"),
    ("/networking/v2.0/floatingips", "neutron-floatingips"),
    ("/networking/v2.0/ports", "neutron-ports-limited"),
    (
        "/networking/v2.0/network-ip-availabilities",
        "neutron-ip-availabilities",
    ),
    ("/volume/v3/volumes/detail", "cinder-volumes"),
    ("/volume/v3/os-services", "cinder-services"),
    ("/volume/v3/scheduler-stats/get_pools", "cinder-pools"),
    ("/volume/v3/snapshots/detail", "cinder-snapshots"),
    ("/image/v2/images", "glance-images"),
    ("/identity/v3/endpoints", "keystone-endpoints"),
    ("/identity/v3/services", "keystone-services"),
    ("/identity/v3/regions", "keystone-regions"),
    ("/identity/v3/projects", "keystone-projects"),
    ("/identity/v3/domains", "keystone-domains"),
];

fn recorded_of(path: &str) -> Option<&'static str> {
    let path = path.split('?').next()?;
    let found = ANSWERS.iter().find(|(of, _)| *of == path);
    found.map(|(_, file)| *file)
}

/// The columns of a printed list: the names in its rows, or the words above its table.
fn columns_in(printed: &str) -> Vec<String> {
    let Some(JsValue::Array(rows)) = js_json::parse(printed) else {
        let head = printed.lines().next().unwrap_or_default();
        return head.split_whitespace().map(str::to_string).collect();
    };
    let mut names: Vec<String> = Vec::new();
    for name in rows
        .iter()
        .filter_map(JsValue::as_object)
        .flat_map(JsObject::keys)
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

#[tokio::test]
async fn a_real_clouds_lists_have_the_columns_that_node_printed() -> TestResult {
    let mut compared = 0;
    for scene in ["healthy", "compute-down"] {
        let api = PathBuf::from(format!("{RECORDINGS}/hibiscus-ovn/{scene}/api"));
        let cloud = FakeCloud::new(move |request| {
            let file = recorded_of(&request.path)?;
            let body = std::fs::read_to_string(api.join(format!("{file}.json"))).ok()?;
            Some(answer(200, &body))
        });
        for recording in std::fs::read_dir(format!("{RECORDINGS}/ai-agent/hibiscus-ovn/{scene}"))? {
            let text = std::fs::read_to_string(recording?.path())?;
            let (command, rest) = text.split_once('\n').ok_or("no command")?;
            let command = command.strip_prefix("$ ").ok_or("no command")?;
            let (_, printed) = rest.split_once("[stdout]\n").ok_or("no output")?;
            let result = cloud.run(&settings(&[]), command).await?;
            assert!(result.success, "{command}: {:?}", result.error);
            let call = cloud.calls().pop().ok_or("no call")?;
            if recorded_of(&call.path).is_some() {
                assert_eq!(
                    columns_in(&result.stdout),
                    columns_in(printed),
                    "{scene}: {command}"
                );
                compared += 1;
            }
        }
    }
    assert!(compared >= 58, "{compared}");
    Ok(())
}

/// The row that `route` prints of each `row`, as JSON on one line.
fn printed(route: &str, row: &str) -> Result<String, String> {
    let row = js_json::parse(row).ok_or(format!("{route}: not JSON"))?;
    // What is no row is left out.
    let rows = project_list_rows(route, &[JsValue::Null, row, JsValue::from("a word")]);
    let rows: Vec<String> = rows.iter().map(js_json::stringify).collect();
    Ok(rows.join("\n"))
}

#[test]
fn a_row_prints_what_an_investigation_reads_of_it() -> TestResult {
    for (route, row, expected) in [
        (
            "server list",
            r#"{"id":"s-1","name":"web-1","status":"ERROR","tenant_id":"p-1","metadata":{"role":"web"},"OS-EXT-STS:task_state":null,"OS-EXT-STS:power_state":4,"OS-EXT-SRV-ATTR:host":"compute-01","OS-EXT-SRV-ATTR:hypervisor_hostname":"compute-01.example.com","OS-EXT-SRV-ATTR:user_data":null,"OS-EXT-AZ:availability_zone":"nova","host_status":"DOWN","flavor":{"original_name":"m1.small","vcpus":1},"addresses":{"payments":[{"addr":"10.0.0.5","version":4},{"addr":"203.0.113.7","version":4}],"storage":[{"addr":"10.1.0.5"}]},"updated":"2026-11-05T05:29:36Z","locked":false,"fault":{"code":500,"message":"No valid host was found.","details":"a traceback"}}"#,
            r#"{"id":"s-1","name":"web-1","status":"ERROR","task_state":null,"power_state":"Shutdown","host":"compute-01","hypervisor":"compute-01.example.com","host_status":"DOWN","availability_zone":"nova","project_id":"p-1","flavor":"m1.small","addresses":"payments=10.0.0.5,203.0.113.7; storage=10.1.0.5","updated":"2026-11-05T05:29:36Z","locked":false,"fault":"No valid host was found."}"#,
        ),
        (
            // One that never got a host.
            "server list",
            r#"{"id":"s-2","OS-EXT-STS:power_state":9,"flavor":{"id":"42"},"addresses":{}}"#,
            r#"{"id":"s-2","task_state":null,"power_state":9,"host":null,"hypervisor":null,"availability_zone":null,"project_id":null,"flavor":"42","addresses":"","fault":null}"#,
        ),
        (
            "hypervisor list",
            r#"{"id":"h-1","hypervisor_hostname":"compute-01.example.com","state":"down","status":"disabled","hypervisor_type":"QEMU","host_ip":"192.0.2.11","service":{"id":"9","host":"compute-01","disabled_reason":"a new disk"},"vcpus":8,"vcpus_used":3,"running_vms":2,"cpu_info":"x","uptime":" 05:29:36 up 12 min\n"}"#,
            r#"{"id":"h-1","hypervisor_hostname":"compute-01.example.com","state":"down","status":"disabled","hypervisor_type":"QEMU","host_ip":"192.0.2.11","service_host":"compute-01","disabled_reason":"a new disk","vcpus":8,"vcpus_used":3,"running_vms":2,"uptime":"05:29:36 up 12 min"}"#,
        ),
        (
            "resource provider list",
            r#"{"uuid":"r-1","name":"compute-01.example.com","generation":7,"links":[],"parent_provider_uuid":null,"root_provider_uuid":"r-1"}"#,
            r#"{"id":"r-1","name":"compute-01.example.com","generation":7,"parent_provider_uuid":null,"root_provider_uuid":"r-1"}"#,
        ),
        (
            "router list",
            r#"{"id":"r-2","name":"edge","status":"ACTIVE","admin_state_up":true,"ha":true,"tenant_id":"p-1","project_id":"p-1","external_gateway_info":{"network_id":"n-1","enable_snat":true},"routes":[]}"#,
            r#"{"id":"r-2","name":"edge","status":"ACTIVE","admin_state_up":true,"ha":true,"external_network":"n-1","project_id":"p-1"}"#,
        ),
        (
            "port list",
            r#"{"id":"o-1","name":"","status":"DOWN","admin_state_up":true,"mac_address":"fa:16:3e:00:00:01","network_id":"n-1","device_id":"s-1","device_owner":"compute:nova","binding:host_id":"compute-01","binding:vif_type":"binding_failed","binding:profile":{},"fixed_ips":[{"subnet_id":"u-1","ip_address":"10.0.0.5"},{"subnet_id":"u-2","ip_address":"2001:db8::5"}],"project_id":"p-1"}"#,
            r#"{"id":"o-1","name":"","status":"DOWN","admin_state_up":true,"mac_address":"fa:16:3e:00:00:01","network_id":"n-1","device_id":"s-1","device_owner":"compute:nova","host":"compute-01","vif_type":"binding_failed","fixed_ips":"10.0.0.5,2001:db8::5","project_id":"p-1"}"#,
        ),
        (
            "volume list",
            r#"{"id":"v-1","name":"data","status":"in-use","size":20,"volume_type":"lvm","bootable":"false","attachments":[{"server_id":"s-1","device":"/dev/vdb"},{"server_id":"s-2"}],"availability_zone":"nova","migration_status":null,"updated_at":"2026-11-05T05:29:36.000000","os-vol-host-attr:host":"compute-01@lvm#lvm","os-vol-tenant-attr:tenant_id":"p-1","links":[]}"#,
            r#"{"id":"v-1","name":"data","status":"in-use","size":20,"volume_type":"lvm","bootable":"false","attached_to":"s-1,s-2","availability_zone":"nova","migration_status":null,"updated_at":"2026-11-05T05:29:36.000000","host":"compute-01@lvm#lvm","project_id":"p-1"}"#,
        ),
        (
            "volume backend pool list",
            r#"{"name":"compute-01@lvm#lvm","capabilities":{"total_capacity_gb":28.5,"free_capacity_gb":3.25,"allocated_capacity_gb":25,"provisioned_capacity_gb":30,"max_over_subscription_ratio":"20.0","reserved_percentage":0,"total_volumes":4,"backend_state":"down","volume_backend_name":"lvm","driver_version":"3.0.0"}}"#,
            r#"{"name":"compute-01@lvm#lvm","total_capacity_gb":28.5,"free_capacity_gb":3.25,"allocated_capacity_gb":25,"provisioned_capacity_gb":30,"max_over_subscription_ratio":"20.0","reserved_percentage":0,"total_volumes":4,"backend_state":"down","volume_backend_name":"lvm"}"#,
        ),
        (
            "volume snapshot list",
            r#"{"id":"t-1","name":"nightly","volume_id":"v-1","status":"error","size":20,"metadata":{},"created_at":"a","updated_at":"b","os-extended-snapshot-attributes:project_id":"p-1","os-extended-snapshot-attributes:progress":"40%"}"#,
            r#"{"id":"t-1","name":"nightly","volume_id":"v-1","status":"error","size":20,"created_at":"a","updated_at":"b","project_id":"p-1","progress":"40%"}"#,
        ),
        (
            // Its service is up, and what it stores on is not.
            "volume service list",
            r#"{"binary":"cinder-volume","host":"compute-01@lvm","zone":"nova","status":"enabled","state":"up","updated_at":"a","disabled_reason":null,"replication_status":"error","active_backend_id":null,"frozen":true,"backend_state":"down","cluster":null}"#,
            r#"{"binary":"cinder-volume","host":"compute-01@lvm","zone":"nova","status":"enabled","state":"up","updated_at":"a","backend_state":"down","disabled_reason":null,"replication_status":"error","frozen":true}"#,
        ),
        (
            "aggregate list",
            r#"{"id":1,"name":"fast","uuid":"a-1","availability_zone":"nova","hosts":["compute-01"],"metadata":{"ssd":"true"},"deleted":false}"#,
            r#"{"id":1,"name":"fast","availability_zone":"nova","hosts":["compute-01"],"metadata":{"ssd":"true"}}"#,
        ),
        (
            "volume backup list",
            r#"{"id":"b-1","name":"nightly","volume_id":"v-1","status":"error","size":20,"container":"backups","is_incremental":false,"fail_reason":"Swift is full","project_id":"p-1","created_at":"a","updated_at":"b"}"#,
            r#"{"id":"b-1","name":"nightly","volume_id":"v-1","status":"error","size":20,"is_incremental":false,"fail_reason":"Swift is full","project_id":"p-1","created_at":"a","updated_at":"b"}"#,
        ),
    ] {
        assert_eq!(printed(route, row)?, expected, "{route}");
    }
    Ok(())
}

#[test]
fn an_instances_power_is_a_word() -> TestResult {
    for (number, word) in [
        (0, "NOSTATE"),
        (1, "Running"),
        (3, "Paused"),
        (4, "Shutdown"),
        (6, "Crashed"),
        (7, "Suspended"),
    ] {
        let row = printed(
            "server list",
            &format!("{{\"OS-EXT-STS:power_state\":{number}}}"),
        )?;
        assert!(
            row.contains(&format!("\"power_state\":\"{word}\"")),
            "{row}"
        );
    }
    Ok(())
}

/// Nova has the services of a zone's hosts in one row, and none for a zone without hosts.
#[test]
fn a_zone_has_a_row_for_each_service_on_each_host() -> TestResult {
    let zones = "availability zone list";
    let nova = r#"{"zoneName":"nova","zoneState":{"available":true},"hosts":{"compute-01":{"nova-compute":{"available":false,"active":true,"updated_at":"a"}},"compute-02":{"nova-compute":{"available":true,"active":true,"updated_at":"b"}}}}"#;
    let rows = [
        r#"{"zone":"nova","zone_available":true,"host":"compute-01","service":"nova-compute","available":false,"active":true,"updated_at":"a"}"#,
        r#"{"zone":"nova","zone_available":true,"host":"compute-02","service":"nova-compute","available":true,"active":true,"updated_at":"b"}"#,
    ];
    assert_eq!(printed(zones, nova)?, rows.join("\n"));
    let empty = r#"{"zoneName":"empty","zoneState":{"available":false},"hosts":null}"#;
    assert_eq!(
        printed(zones, empty)?,
        r#"{"zone":"empty","zone_available":false}"#
    );
    Ok(())
}

/// The services that a cloud may not run, each as a real one answered: the first row.
#[test]
fn shares_zones_containers_and_databases_have_columns_too() -> TestResult {
    let dns = "services-designate-barbican-swift/designate-error/api/designate";
    let zones = format!("{dns}-zones");
    let recordsets = format!("{dns}-recordsets-ou-error.example.org.");
    for (route, file, key, expected) in [
        (
            "share list",
            "services-manila/share-error/api/manila-shares",
            "shares",
            r#"{"id":"dc946347-57a2-4171-b8c7-b7935405cc1d","name":"ou-share-error","status":"error","size":1,"share_proto":"NFS","share_type":"ou-nowhere","host":"","availability_zone":null,"share_network_id":null,"share_server_id":null,"project_id":"80e140ff1a3e4adc9a3d0bc5c265bc5c","created_at":"2026-11-05T03:47:56.690723"}"#,
        ),
        (
            "share service list",
            "services-manila/share-service-stopped/api/manila-services",
            "services",
            r#"{"id":1,"binary":"manila-share","host":"compute-01@alpha","zone":"manila-zone-0","status":"enabled","state":"stopped","updated_at":"2026-11-05T03:50:02.847562"}"#,
        ),
        (
            "share pool list",
            "services-manila/baseline/api/manila-pools",
            "pools",
            r#"{"name":"compute-01@alpha#fake_pool_for_ALPHA","total_capacity_gb":1230,"free_capacity_gb":1210,"reserved_percentage":0,"share_backend_name":"ALPHA","driver_handles_share_servers":false}"#,
        ),
        (
            "zone list",
            zones.as_str(),
            "zones",
            r#"{"id":"634caaf6-b532-4613-842a-3191e87ee20a","name":"ou-active.example.org.","type":"PRIMARY","status":"PENDING","action":"UPDATE","serial":1793853008,"ttl":3600,"pool_id":"794ccc2c-d751-44fe-b57f-8894c9f5c842","masters":[],"project_id":"ae4a67bb74a44dddb73258c2b4fa0bb6","created_at":"2026-11-05T04:27:04.000000","updated_at":"2026-11-05T04:30:41.000000","transferred_at":null}"#,
        ),
        (
            "recordset list",
            recordsets.as_str(),
            "recordsets",
            r#"{"id":"109a0ec6-44ed-4a26-9e0a-c50e23e503f3","name":"ou-error.example.org.","type":"SOA","records":["ns1.devstack.org. hostmaster.example.org. 1793853001 3509 600 86400 3600"],"status":"ERROR","action":"CREATE","ttl":null,"created_at":"2026-11-05T04:30:01.000000","updated_at":null}"#,
        ),
        (
            "container list",
            "services-designate-barbican-swift/swift-baseline/api/swift-account",
            "",
            r#"{"name":"ou-container-admin","count":0,"bytes":0,"last_modified":"2026-11-05T04:36:24.482430","storage_policy":"Policy-0"}"#,
        ),
        (
            "database instance list",
            "services-trove/instance-error/api/trove-mgmt-instances",
            "instances",
            r#"{"id":"05c54197-08e7-4989-a5b2-dda7b57eb018","name":"ou-db-no-host","status":"ERROR","operating_status":"","service_status":"NEW","service_status_updated":"2026-11-05T04:38:02","task_description":"Build error: Server.","datastore":"mysql","version":"8.4","flavor":"62fc1d0d-ac45-4865-adb0-7186f6495104","volume_size":1,"volume_id":"73c28cb8-962b-40f8-8d69-9dc61fbfe6ac","server_id":null,"region":"RegionOne","project_id":"be5872d641e34ab18a2151cc7c1cee73","created":"2026-11-05T04:38:02","updated":"2026-11-05T04:38:08","fault":"Failed to create server for instance 05c54197-08e7-4989-a5b2-dda7b57eb018\nFlavor's disk is too small for requested image.\nFlavor disk is 1073741824 bytes, image is 1482168320 bytes.\n(HTTP 400) (Request-ID: req-353656a5-a19c-4923-8a84-f92a4401bf96)"}"#,
        ),
    ] {
        let text = std::fs::read_to_string(format!("{RECORDINGS}/{file}.json"))?;
        let body = js_json::parse(&text).ok_or(route)?;
        // Swift's list is one itself.
        let rows = body.as_array().or_else(|| body.get(key)?.as_array());
        let rows = project_list_rows(route, rows.unwrap_or_default());
        let first = rows.first().map(js_json::stringify);
        assert_eq!(first.as_deref(), Some(expected), "{route}");
    }
    Ok(())
}
