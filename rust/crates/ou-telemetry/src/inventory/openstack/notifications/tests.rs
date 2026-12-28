//! Node's `OpenStackNotifications.test.ts`, case for case: hand-written fixtures from
//! Nova's versioned notification samples and oslo.messaging's log driver.

use super::*;
use serde_json::json;

const INSTANCE: &str = "1cd8b1e6-41ab-4e40-a4c6-b8b1a7d1f9f0";
const REQUEST: &str = "req-2d6c83a1-8d7d-4f53-a5a2-5cf0f9a5e0c1";
const USER: &str = "0123456789abcdef0123456789abcdef";
const PROJECT: &str = "fedcba9876543210fedcba9876543210";

fn notification(event_type: &str, fields: Value, more: Value) -> Value {
    let mut message = json!({
        "message_id": "6d3e8f6b-9f4a-4d3d-9a6b-1f1b2a3c4d5e",
        "publisher_id": "nova-compute:compute-01",
        "event_type": event_type,
        "priority": "INFO",
        "timestamp": "2026-10-30 10:00:00.654321",
        "payload": { "nova_object.data": fields },
    });
    if let (Some(message), Some(more)) = (message.as_object_mut(), more.as_object()) {
        for (key, value) in more {
            message.insert(key.clone(), value.clone());
        }
    }
    message
}

fn event_of(message: Value) -> Result<OpenStackEvent, String> {
    read_notification(&message, &LineContext::default())
        .ok_or_else(|| format!("{message} is a notification"))
}

fn instance_fields() -> Value {
    json!({
        "uuid": INSTANCE,
        "display_name": "web-1",
        "host": "compute-01",
        "node": "compute-01.example.internal",
        "state": "active",
        "tenant_id": PROJECT,
        "user_id": USER,
        "request_id": REQUEST,
        "action_initiator_user": USER,
        "action_initiator_project": PROJECT,
    })
}

fn with(mut fields: Value, extra: Value) -> Value {
    if let (Some(fields), Some(extra)) = (fields.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            fields.insert(key.clone(), value.clone());
        }
    }
    fields
}

fn instance(event_type: &str) -> Result<OpenStackEvent, String> {
    event_of(notification(event_type, instance_fields(), json!({})))
}

fn iso(at: Option<DateTime<Utc>>) -> Option<String> {
    at.map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

#[test]
fn the_time_a_notification_says_is_utc_as_oslo_messaging_writes_it_with_no_zone(
) -> Result<(), String> {
    let time = read_notification_time(Some(&json!("2026-10-30 10:00:00.654321")));
    assert_eq!(iso(time).as_deref(), Some("2026-10-30T10:00:00.654Z"));
    for (text, expected) in [
        ("2026-10-30T10:00:00Z", "2026-10-30T10:00:00.000Z"),
        ("2026-10-30T10:00:00.000000", "2026-10-30T10:00:00.000Z"),
        ("2026-10-30T10:00:00+02:00", "2026-10-30T08:00:00.000Z"),
        ("2026-10-30T10:00:00-02:00", "2026-10-30T12:00:00.000Z"),
    ] {
        let time = read_notification_time(Some(&json!(text)));
        assert_eq!(iso(time).as_deref(), Some(expected), "{text}");
    }
    for value in [
        json!(""),
        json!("not a time"),
        json!(12),
        Value::Null,
        json!({}),
        json!("2026".repeat(40)),
    ] {
        assert_eq!(read_notification_time(Some(&value)), None, "{value}");
    }
    assert_eq!(read_notification_time(None), None);
    Ok(())
}

#[test]
fn what_is_not_a_notification() -> Result<(), String> {
    for message in [
        Value::Null,
        json!("text"),
        json!([]),
        json!({}),
        json!({ "event_type": "x" }),
        json!({ "event_type": "", "payload": {} }),
        json!({ "event_type": "x", "payload": "text" }),
        json!({ "event_type": 12, "payload": {} }),
    ] {
        assert!(
            read_notification(&message, &LineContext::default()).is_none(),
            "{message}"
        );
    }
    Ok(())
}

#[test]
fn instance_create_with_everything_a_feed_and_a_suspect_need() -> Result<(), String> {
    let event = instance("instance.create.end")?;
    assert_eq!(event.event_type, "instance.create.end");
    assert_eq!(event.outcome, Outcome::Succeeded);
    assert_eq!(event.importance, Importance::Change);
    assert_eq!(
        event.part,
        Some(EventPart {
            kind: kind::INSTANCE,
            id: INSTANCE.to_string(),
            name: "web-1".to_string(),
            binary: String::new(),
        })
    );
    assert_eq!(event.title, "Instance web-1: created");
    assert_eq!(event.request_id, REQUEST);
    assert_eq!(event.user_id, USER);
    assert_eq!(event.project_id, PROJECT);
    assert_eq!(event.instance_id, INSTANCE);
    assert_eq!(event.host, "compute-01");
    assert_eq!(event.hypervisor, "compute-01.example.internal");
    assert_eq!(event.status, "active");
    assert!(event.moves_state);
    assert_eq!(iso(event.time).as_deref(), Some("2026-10-30T10:00:00.654Z"));
    assert_eq!(event.publisher_service, "nova-compute");
    assert_eq!(event.publisher_host, "compute-01");
    Ok(())
}

#[test]
fn a_step_on_the_way_is_kept_to_follow_a_request_by_and_drawn_nowhere() -> Result<(), String> {
    let event = instance("instance.create.start")?;
    assert_eq!(event.outcome, Outcome::Started);
    assert_eq!(event.importance, Importance::Trail);
    assert!(!event.moves_state);
    assert_eq!(event.title, "Instance web-1: instance.create.start");
    Ok(())
}

#[test]
fn each_action_reads_as_a_person_says_it() -> Result<(), String> {
    for (event_type, title) in [
        (
            "instance.live_migration_post.end",
            "Instance web-1: live migrated",
        ),
        (
            "instance.volume_attach.end",
            "Instance web-1: volume attached",
        ),
        (
            "instance.volume_detach.end",
            "Instance web-1: volume detached",
        ),
        ("instance.power_off.end", "Instance web-1: stopped"),
        ("instance.power_on.end", "Instance web-1: started"),
        ("instance.rebuild.end", "Instance web-1: rebuilt"),
        (
            "instance.resize_finish.end",
            "Instance web-1: resize finished",
        ),
        ("instance.evacuate", "Instance web-1: evacuated"),
        ("instance.shelve.end", "Instance web-1: shelved"),
        ("instance.migrate.end", "Instance web-1: migrated"),
        ("instance.delete.end", "Instance web-1: deleted"),
        (
            "instance.frobnicate.end",
            "Instance web-1: instance.frobnicate.end",
        ),
    ] {
        assert_eq!(instance(event_type)?.title, title, "{event_type}");
    }
    Ok(())
}

#[test]
fn the_steps_of_something_bigger_and_what_a_person_waited_for() -> Result<(), String> {
    for event_type in [
        "instance.shutdown.end",
        "instance.resize_prep.end",
        "instance.resize.end",
        "instance.rebuild_scheduled",
        "instance.live_migration_pre.end",
        "instance.live_migration_post_dest.end",
        "instance.update",
    ] {
        assert_eq!(
            instance(event_type)?.importance,
            Importance::Trail,
            "{event_type}"
        );
    }
    for event_type in [
        "instance.resize_finish.end",
        "instance.resize_confirm.end",
        "instance.resize_revert.end",
        "instance.live_migration_post.end",
        "instance.live_migration_rollback.end",
    ] {
        assert_eq!(
            instance(event_type)?.importance,
            Importance::Change,
            "{event_type}"
        );
    }
    Ok(())
}

#[test]
fn deleting_moves_no_state_and_an_instance_named_by_nothing_but_its_id() -> Result<(), String> {
    assert!(!instance("instance.delete.end")?.moves_state);
    let event = event_of(notification(
        "instance.power_off.end",
        json!({ "uuid": INSTANCE }),
        json!({}),
    ))?;
    assert_eq!(event.title, format!("Instance {INSTANCE}: stopped"));
    Ok(())
}

#[test]
fn the_line_s_own_context_fills_what_the_notification_leaves_out() -> Result<(), String> {
    let message = notification(
        "instance.power_off.end",
        json!({ "uuid": INSTANCE }),
        json!({}),
    );
    let line = LineContext {
        request_id: REQUEST,
        user_id: USER,
        project_id: PROJECT,
        ..LineContext::default()
    };
    let event = read_notification(&message, &line);
    assert_eq!(event.as_ref().map(|e| e.request_id.as_str()), Some(REQUEST));
    assert_eq!(event.as_ref().map(|e| e.user_id.as_str()), Some(USER));
    assert_eq!(event.as_ref().map(|e| e.project_id.as_str()), Some(PROJECT));
    Ok(())
}

#[test]
fn a_state_update_moves_state_only_when_a_state_changed() -> Result<(), String> {
    let update = |old: &str, new: &str| -> Result<bool, String> {
        Ok(event_of(notification(
            "instance.update",
            with(
                instance_fields(),
                json!({ "state_update": { "nova_object.data": {
                    "old_state": old, "state": new,
                    "old_task_state": null, "new_task_state": null,
                } } }),
            ),
            json!({}),
        ))?
        .moves_state)
    };
    assert!(update("building", "active")?);
    assert!(!update("active", "active")?);
    Ok(())
}

#[test]
fn an_action_s_error_with_the_reason_its_fault_gives() -> Result<(), String> {
    let event = event_of(notification(
        "instance.live_migration_pre.error",
        with(
            instance_fields(),
            json!({ "fault": { "nova_object.data": {
                "exception": "MigrationPreCheckError",
                "exception_message": "Migration pre-check error",
            } } }),
        ),
        json!({ "priority": "ERROR" }),
    ))?;
    assert_eq!(event.outcome, Outcome::Failed);
    assert_eq!(event.importance, Importance::Change);
    assert_eq!(event.failure, Some(Failure::Action));
    assert_eq!(event.exception, "MigrationPreCheckError");
    assert_eq!(event.reason, "Migration pre-check error");
    assert_eq!(
        event.title,
        "Instance web-1: live migration failed: Migration pre-check error"
    );
    assert!(event.moves_state);
    Ok(())
}

#[test]
fn compute_exception_with_and_without_an_instance() -> Result<(), String> {
    let event = event_of(notification(
        "compute.exception",
        json!({
            "uuid": INSTANCE,
            "exception": "InstanceNotFound",
            "exception_message": "Instance could not be found.",
        }),
        json!({ "priority": "ERROR" }),
    ))?;
    assert_eq!(event.outcome, Outcome::Failed);
    assert_eq!(event.failure, Some(Failure::Action));
    assert_eq!(event.reason, "Instance could not be found.");
    assert!(event.title.contains("compute failed"));
    assert_eq!(
        event.part.as_ref().map(|part| part.kind),
        Some(kind::INSTANCE)
    );

    let machine = event_of(json!({
        "event_type": "compute.exception",
        "publisher_id": "compute.compute-01",
        "priority": "ERROR",
        "payload": { "nova_object.data": {
            "exception": "FlavorDiskSmallerThanImage",
            "exception_message": "Flavor's disk is too small for requested image.",
            "function_name": "rebuild_instance",
            "module_name": "nova.compute.manager",
        } },
    }))?;
    assert_eq!(machine.part, None);
    assert_eq!(machine.failure, Some(Failure::Action));
    assert_eq!(
        machine.title,
        "Host compute-01: compute failed: Flavor's disk is too small for requested image."
    );
    assert_eq!(machine.host, "compute-01");
    Ok(())
}

#[test]
fn cinder_s_scheduler_which_could_not_place_a_volume_names_it_from_the_request(
) -> Result<(), String> {
    let event = event_of(json!({
        "event_type": "scheduler.create_volume",
        "publisher_id": "scheduler.compute-01",
        "priority": "ERROR",
        "payload": {
            "request_spec": {
                "volume_id": "vol-1",
                "volume": {
                    "id": "vol-1",
                    "display_name": "data",
                    "project_id": "project-1",
                    "user_id": "user-1",
                    "status": "creating",
                },
            },
            "state": "error",
            "method": "create_volume",
            "reason": "NoValidBackend('No valid backend was found.')",
        },
    }))?;
    assert_eq!(
        event.part,
        Some(EventPart {
            kind: kind::VOLUME,
            id: "vol-1".to_string(),
            name: "data".to_string(),
            binary: String::new(),
        })
    );
    assert_eq!(event.outcome, Outcome::Failed);
    assert_eq!(event.importance, Importance::Change);
    assert_eq!(event.failure, Some(Failure::Scheduling));
    assert_eq!(
        event.title,
        "Volume data: create failed: NoValidBackend('No valid backend was found.')"
    );
    assert_eq!(event.project_id, "project-1");
    assert_eq!(event.user_id, "user-1");
    Ok(())
}

#[test]
fn scheduling_failures_as_documented_and_as_really_sent() -> Result<(), String> {
    let documented = event_of(notification(
        "scheduler.select_destinations.error",
        json!({ "exception": "NoValidHost", "exception_message": "No valid host was found." }),
        json!({ "priority": "ERROR" }),
    ))?;
    assert_eq!(documented.failure, Some(Failure::Scheduling));
    assert_eq!(documented.importance, Importance::Change);

    let sent = event_of(notification(
        "compute_task.build_instances.error",
        json!({
            "instance_uuid": INSTANCE,
            "reason": { "nova_object.data": {
                "exception": "NoValidHost",
                "exception_message": "No valid host was found. There are not enough hosts available.",
            } },
        }),
        json!({ "priority": "ERROR" }),
    ))?;
    assert_eq!(sent.failure, Some(Failure::Scheduling));
    assert_eq!(
        sent.part.as_ref().map(|part| part.id.as_str()),
        Some(INSTANCE)
    );
    assert!(sent.reason.contains("No valid host"));
    Ok(())
}

#[test]
fn each_failed_step_reads_as_a_person_says_it() -> Result<(), String> {
    for (event_type, word) in [
        ("compute_task.build_instances.error", "build"),
        ("compute_task.migrate_server.error", "migration"),
        ("compute_task.rebuild_server.error", "rebuild"),
        ("compute_task.unshelve_instance.error", "unshelve"),
        ("scheduler.select_destinations.error", "scheduling"),
        ("instance.live_migration_pre.error", "live migration"),
        ("instance.power_off.error", "stop"),
        ("instance.volume_attach.error", "volume attach"),
        ("instance.frobnicate.error", "frobnicate"),
    ] {
        let event = event_of(notification(
            event_type,
            json!({ "instance_uuid": INSTANCE }),
            json!({ "priority": "ERROR" }),
        ))?;
        assert_eq!(
            event.title,
            format!("Instance {INSTANCE}: {word} failed"),
            "{event_type}"
        );
    }
    Ok(())
}

#[test]
fn the_older_form_whose_reason_is_words_and_a_priority_of_error() -> Result<(), String> {
    let event = event_of(json!({
        "event_type": "compute.instance.create.error",
        "priority": "ERROR",
        "publisher_id": "compute.compute-01",
        "payload": { "instance_id": INSTANCE, "message": "Build of instance aborted" },
    }))?;
    assert_eq!(event.outcome, Outcome::Failed);
    assert_eq!(event.reason, "Build of instance aborted");
    assert_eq!(
        event.part.as_ref().map(|part| part.id.as_str()),
        Some(INSTANCE)
    );
    assert_eq!(event.host, "compute-01");

    let critical = event_of(notification(
        "instance.power_off.end",
        instance_fields(),
        json!({ "priority": "CRITICAL" }),
    ))?;
    assert_eq!(critical.outcome, Outcome::Failed);
    Ok(())
}

#[test]
fn a_reason_is_cut_to_a_length_a_feed_can_show() -> Result<(), String> {
    let event = event_of(notification(
        "instance.create.error",
        with(
            instance_fields(),
            json!({ "fault": { "nova_object.data": { "exception_message": "x".repeat(10000) } } }),
        ),
        json!({ "priority": "ERROR" }),
    ))?;
    assert_eq!(event.reason.chars().count(), MAX_EVENT_REASON_LENGTH);
    Ok(())
}

#[test]
fn a_compute_service_disabled_enabled_and_forced_down() -> Result<(), String> {
    let service = json!({
        "binary": "nova-compute",
        "host": "compute-01",
        "disabled": true,
        "disabled_reason": "maintenance",
        "forced_down": false,
    });
    let event = event_of(notification("service.update", service.clone(), json!({})))?;
    assert_eq!(
        event.part.as_ref().map(|part| part.kind),
        Some(kind::SERVICE)
    );
    assert_eq!(
        event.part.as_ref().map(|part| part.binary.as_str()),
        Some("nova-compute")
    );
    assert_eq!(
        event.title,
        "Service nova-compute on compute-01: disabled: maintenance"
    );
    assert_eq!(event.importance, Importance::Change);
    assert!(event.moves_state);

    let enabled = event_of(notification(
        "service.update",
        with(service.clone(), json!({ "disabled": false })),
        json!({}),
    ))?;
    assert_eq!(enabled.title, "Service nova-compute on compute-01: enabled");

    let forced = event_of(notification(
        "service.update",
        with(service, json!({ "forced_down": true })),
        json!({}),
    ))?;
    assert_eq!(
        forced.title,
        "Service nova-compute on compute-01: forced down"
    );

    let no_reason = event_of(notification(
        "service.update",
        json!({ "binary": "nova-compute", "host": "compute-01", "disabled": true }),
        json!({}),
    ))?;
    assert_eq!(
        no_reason.title,
        "Service nova-compute on compute-01: disabled"
    );

    let no_host = event_of(notification(
        "service.update",
        json!({ "binary": "nova-compute" }),
        json!({}),
    ))?;
    assert_eq!(no_host.part, None);
    Ok(())
}

#[test]
fn neutron_s_parts_each_name_their_resource() -> Result<(), String> {
    for (event_type, resource, part_kind) in [
        ("network.create.end", "network", kind::NETWORK),
        ("subnet.update.end", "subnet", kind::SUBNET),
        ("router.delete.end", "router", kind::ROUTER),
        ("floatingip.create.end", "floatingip", kind::FLOATING_IP),
    ] {
        let event = event_of(json!({
            "event_type": event_type,
            "priority": "INFO",
            "publisher_id": "network.controller",
            "payload": { resource: { "id": "abc", "name": "named" } },
        }))?;
        let part = event.part.as_ref();
        assert_eq!(part.map(|part| part.kind), Some(part_kind), "{event_type}");
        assert_eq!(part.map(|part| part.id.as_str()), Some("abc"));
        assert_eq!(part.map(|part| part.name.as_str()), Some("named"));
        assert_eq!(event.importance, Importance::Change);
    }
    let deleted =
        event_of(json!({ "event_type": "router.delete.end", "payload": { "router_id": "abc" } }))?;
    assert_eq!(deleted.part.map(|part| part.id), Some("abc".to_string()));
    Ok(())
}

#[test]
fn a_router_s_interface_is_the_router_s() -> Result<(), String> {
    let added = event_of(json!({
        "event_type": "router.interface.create",
        "priority": "INFO",
        "publisher_id": "network.controller",
        "payload": { "router_interface": {
            "id": "the-router",
            "tenant_id": PROJECT,
            "port_id": "the-port",
            "subnet_id": "the-subnet",
        } },
    }))?;
    assert_eq!(
        added.part.as_ref().map(|part| part.kind),
        Some(kind::ROUTER)
    );
    assert_eq!(
        added.part.as_ref().map(|part| part.id.as_str()),
        Some("the-router")
    );
    assert_eq!(added.title, "Router the-router: interface added");
    assert_eq!(added.project_id, PROJECT);
    assert_eq!(added.importance, Importance::Change);

    let removed = event_of(json!({
        "event_type": "router.interface.delete",
        "payload": { "router_interface": { "id": "the-router" } },
    }))?;
    assert_eq!(removed.title, "Router the-router: interface removed");

    let owned = event_of(json!({
        "event_type": "network.create.end",
        "payload": { "network": { "id": "abc", "name": "n", "project_id": PROJECT, "tenant_id": "x" } },
    }))?;
    assert_eq!(owned.project_id, PROJECT);
    Ok(())
}

#[test]
fn what_has_no_page_still_reads_as_what_it_is() -> Result<(), String> {
    for (event_type, resource, fields, title) in [
        (
            "security_group.create.end",
            "security_group",
            json!({ "name": "web" }),
            "Security group web: created",
        ),
        (
            "security_group.delete.end",
            "security_group",
            json!({}),
            "Security group: deleted",
        ),
        (
            "security_group_rule.create.end",
            "security_group_rule",
            json!({}),
            "Security group rule: created",
        ),
        (
            "subnetpool.update.end",
            "subnetpool",
            json!({ "name": "pool" }),
            "Subnet pool pool: updated",
        ),
        (
            "trunk.create.end",
            "trunk",
            json!({ "name": "t" }),
            "Trunk t: created",
        ),
    ] {
        let event = event_of(json!({ "event_type": event_type, "payload": { resource: fields } }))?;
        assert_eq!(event.part, None, "{event_type}");
        assert_eq!(event.title, title);
    }
    assert_eq!(
        event_of(notification(
            "keypair.create.end",
            json!({ "name": "deploy" }),
            json!({})
        ))?
        .title,
        "Key pair deploy: created"
    );
    assert_eq!(
        event_of(notification(
            "server_group.delete",
            json!({ "name": "ha" }),
            json!({})
        ))?
        .title,
        "Server group ha: deleted"
    );
    let aggregate = event_of(notification(
        "aggregate.add_host.end",
        json!({ "name": "rack-1" }),
        json!({}),
    ))?;
    assert_eq!(aggregate.part, None);
    assert_eq!(aggregate.importance, Importance::Change);
    assert_eq!(aggregate.title, "Aggregate rack-1: host added");
    Ok(())
}

#[test]
fn a_port_is_a_step_of_what_uses_it_and_names_its_instance() -> Result<(), String> {
    let port = event_of(
        json!({ "event_type": "port.update.end", "payload": { "port": { "id": "abc" } } }),
    )?;
    assert_eq!(port.importance, Importance::Trail);
    assert_eq!(port.part, None);

    let of_instance = event_of(json!({
        "event_type": "port.update.end",
        "payload": { "port": { "id": "abc", "device_id": INSTANCE, "device_owner": "compute:nova" } },
    }))?;
    assert_eq!(of_instance.instance_id, INSTANCE);
    let of_router = event_of(json!({
        "event_type": "port.update.end",
        "payload": { "port": { "id": "abc", "device_id": "the-router", "device_owner": "network:router_interface" } },
    }))?;
    assert_eq!(of_router.instance_id, "");
    let rule = event_of(json!({
        "event_type": "security_group_rule.create.end",
        "payload": { "security_group_rule": { "id": "abc" } },
    }))?;
    assert_eq!(rule.part, None);
    Ok(())
}

#[test]
fn cinder_s_volumes_snapshots_and_backups() -> Result<(), String> {
    let start = event_of(json!({
        "event_type": "volume.attach.start",
        "publisher_id": "volume.compute-01@lvm",
        "payload": { "volume_id": "vol-1", "display_name": "data" },
    }))?;
    assert_eq!(start.importance, Importance::Trail);
    assert!(!start.moves_state);

    for (event_type, part_kind, id_field, moves_state) in [
        ("volume.attach.end", kind::VOLUME, "volume_id", true),
        ("volume.detach.end", kind::VOLUME, "volume_id", true),
        ("volume.create.end", kind::VOLUME, "volume_id", true),
        ("snapshot.create.end", kind::SNAPSHOT, "snapshot_id", false),
        ("backup.create.end", kind::BACKUP, "backup_id", false),
    ] {
        let event = event_of(json!({
            "event_type": event_type,
            "priority": "INFO",
            "publisher_id": "volume.controller@lvm",
            "payload": { id_field: "abc", "display_name": "data", "status": "in-use" },
        }))?;
        let part = event.part.as_ref();
        assert_eq!(part.map(|part| part.kind), Some(part_kind), "{event_type}");
        assert_eq!(part.map(|part| part.id.as_str()), Some("abc"));
        assert_eq!(part.map(|part| part.name.as_str()), Some("data"));
        assert_eq!(event.moves_state, moves_state, "{event_type}");
        assert_eq!(event.status, "in-use");
    }
    Ok(())
}

#[test]
fn glance_s_image_and_the_machine_each_publisher_names() -> Result<(), String> {
    let event = event_of(json!({
        "event_type": "image.activate",
        "priority": "INFO",
        "publisher_id": "image.controller",
        "payload": { "id": "abc", "name": "cirros" },
    }))?;
    assert_eq!(event.part.as_ref().map(|part| part.kind), Some(kind::IMAGE));
    assert_eq!(event.title, "Image cirros: activated");
    assert!(event.moves_state);
    assert_eq!(event.publisher_service, "image");
    assert_eq!(event.publisher_host, "controller");

    for (event_type, payload, publisher, host) in [
        (
            "volume.create.end",
            json!({ "volume_id": "abc", "host": "controller@lvm#pool" }),
            "volume.controller@lvm",
            "controller",
        ),
        (
            "snapshot.create.end",
            json!({ "snapshot_id": "abc" }),
            "snapshot.controller@lvm",
            "controller",
        ),
        (
            "image.activate",
            json!({ "id": "abc" }),
            "image.localhost",
            "",
        ),
        (
            "image.activate",
            json!({ "id": "abc" }),
            "image.controller",
            "controller",
        ),
    ] {
        let event = event_of(
            json!({ "event_type": event_type, "publisher_id": publisher, "payload": payload }),
        )?;
        assert_eq!(event.host, host, "{event_type} from {publisher}");
    }

    for (status, importance) in [
        ("queued", Importance::Trail),
        ("saving", Importance::Trail),
        ("importing", Importance::Trail),
        ("active", Importance::Change),
        ("deactivated", Importance::Change),
    ] {
        let event = event_of(json!({
            "event_type": "image.update",
            "payload": { "id": "abc", "name": "n", "status": status },
        }))?;
        assert_eq!(event.importance, importance, "{status}");
    }
    let upload = event_of(json!({ "event_type": "image.upload", "payload": { "id": "abc" } }))?;
    assert_eq!(upload.importance, Importance::Trail);
    Ok(())
}

#[test]
fn nova_s_flavors() -> Result<(), String> {
    let event = event_of(notification(
        "flavor.create",
        json!({ "flavorid": "f1", "name": "tiny" }),
        json!({}),
    ))?;
    assert_eq!(
        event.part,
        Some(EventPart {
            kind: kind::FLAVOR,
            id: "f1".to_string(),
            name: "tiny".to_string(),
            binary: String::new(),
        })
    );
    Ok(())
}

#[test]
fn what_says_nothing_happened_is_routine_and_a_failure_among_them_is_heard() -> Result<(), String> {
    for event_type in [
        "metrics.update",
        "compute.metrics.update",
        "compute.instance.exists",
        "instance.exists",
        "volume.usage",
        "snapshot.exists",
        "capacity.pool",
        "capacity.backend",
        "l3.meter",
    ] {
        let event = event_of(json!({ "event_type": event_type, "payload": {} }))?;
        assert_eq!(event.importance, Importance::Routine, "{event_type}");
    }
    let failed =
        event_of(json!({ "event_type": "volume.usage", "priority": "ERROR", "payload": {} }))?;
    assert_eq!(failed.outcome, Outcome::Failed);
    Ok(())
}

#[test]
fn the_older_notifications_one_level_up() -> Result<(), String> {
    let event = event_of(json!({
        "event_type": "compute.instance.create.end",
        "publisher_id": "compute.compute-01",
        "payload": {
            "instance_id": INSTANCE,
            "display_name": "web-1",
            "tenant_id": PROJECT,
            "user_id": USER,
        },
    }))?;
    assert_eq!(
        event.part.as_ref().map(|part| part.kind),
        Some(kind::INSTANCE)
    );
    assert_eq!(
        event.part.as_ref().map(|part| part.id.as_str()),
        Some(INSTANCE)
    );
    assert_eq!(event.title, "Instance web-1: created");
    Ok(())
}

#[test]
fn a_probe_s_reading_of_an_instance_s_actions_reads_as_the_notification_it_stands_in_for(
) -> Result<(), String> {
    let event = event_of(notification(
        "instance.reboot.error",
        json!({
            "uuid": INSTANCE,
            "display_name": "web-1",
            "request_id": REQUEST,
            "fault": { "nova_object.data": { "exception_message": "No valid host was found" } },
        }),
        json!({
            "message_id": format!("{PROBE_ACTION_MESSAGE_PREFIX}{INSTANCE}/{REQUEST}/failed"),
            "publisher_id": "nova-api",
            "priority": "ERROR",
        }),
    ))?;
    assert_eq!(event.outcome, Outcome::Failed);
    assert_eq!(event.failure, Some(Failure::Scheduling));
    assert_eq!(event.publisher_service, "nova-api");
    assert!(event.message_id.starts_with(PROBE_ACTION_MESSAGE_PREFIX));
    Ok(())
}

#[test]
fn whatever_arrives_nothing_panics() -> Result<(), String> {
    let values = [
        Value::Null,
        json!("text"),
        json!(12),
        json!([]),
        json!({}),
        json!({ "nova_object.data": null }),
        json!({ "nova_object.data": "text" }),
        json!({ "id": 12 }),
    ];
    let keys = [
        "uuid",
        "fault",
        "reason",
        "state_update",
        "host",
        "node",
        "network",
        "id",
        "binary",
        "disabled",
    ];
    let words = [
        "instance.",
        "compute.",
        "compute_task.",
        "scheduler.",
        "service.",
        "volume.",
        "image.",
        "network.",
        "x",
        ".",
        "start",
        "end",
        "error",
        "update",
        "exists",
    ];
    for index in 0..2000usize {
        let event_type: String = (0..(index % 5 + 1))
            .map(|step| words[(index * 7 + step * 3) % words.len()])
            .collect();
        let mut fields = Map::new();
        for (position, key) in keys.iter().enumerate() {
            fields.insert(
                (*key).to_string(),
                values[(index + position) % values.len()].clone(),
            );
        }
        let message = json!({ "event_type": event_type, "payload": fields });
        if let Some(event) = read_notification(&message, &LineContext::default()) {
            assert!(!event.title.is_empty(), "{message}");
        }
    }
    Ok(())
}

#[test]
fn maps_every_known_action_and_failed_step_word() {
    for (action, expected) in [
        ("create", "created"),
        ("delete", "deleted"),
        ("update", "updated"),
        ("power_on", "started"),
        ("power_off", "stopped"),
        ("shutdown", "shut down"),
        ("reboot", "rebooted"),
        ("rebuild", "rebuilt"),
        ("resize", "resized"),
        ("migrate", "migrated"),
        ("live_migration", "live migrated"),
        ("resize_finish", "resize finished"),
        ("resize_prep", "resize prepared"),
        ("resize_confirm", "resize confirmed"),
        ("resize_revert", "resize reverted"),
        ("live_migration_pre", "live migration prepared"),
        ("live_migration_rollback", "live migration rolled back"),
        ("live_migration_abort", "live migration aborted"),
        ("live_migration_post", "live migrated"),
        (
            "live_migration_post_dest",
            "live migration finished on its destination",
        ),
        (
            "live_migration_force_complete",
            "live migration forced to complete",
        ),
        ("evacuate", "evacuated"),
        ("pause", "paused"),
        ("unpause", "unpaused"),
        ("suspend", "suspended"),
        ("resume", "resumed"),
        ("shelve", "shelved"),
        ("shelve_offload", "shelved and offloaded"),
        ("unshelve", "unshelved"),
        ("rescue", "rescued"),
        ("unrescue", "unrescued"),
        ("soft_delete", "soft deleted"),
        ("restore", "restored"),
        ("lock", "locked"),
        ("unlock", "unlocked"),
        ("snapshot", "snapshotted"),
        ("volume_attach", "volume attached"),
        ("volume_detach", "volume detached"),
        ("volume_swap", "volume swapped"),
        ("interface_attach", "interface attached"),
        ("interface_detach", "interface detached"),
        ("trigger_crash_dump", "crash dump triggered"),
        ("attach", "attached"),
        ("detach", "detached"),
        ("extend", "extended"),
        ("retype", "retyped"),
        ("activate", "activated"),
        ("deactivate", "deactivated"),
        ("reactivate", "reactivated"),
        ("upload", "uploaded"),
        ("add_host", "host added"),
        ("remove_host", "host removed"),
        ("update_metadata", "metadata updated"),
        ("update_prop", "properties updated"),
    ] {
        assert_eq!(action_word(action), Some(expected), "action={action}");
    }
    assert_eq!(action_word("unknown_action"), None);

    for (step, expected) in [
        ("build_instances", "build"),
        ("migrate_server", "migration"),
        ("rebuild_server", "rebuild"),
        ("unshelve_instance", "unshelve"),
        ("select_destinations", "scheduling"),
        ("create_volume", "create"),
        ("live_migration", "live migration"),
        ("live_migration_pre", "live migration"),
        ("live_migration_post", "live migration"),
        ("power_off", "stop"),
        ("power_on", "start"),
        ("volume_attach", "volume attach"),
        ("volume_detach", "volume detach"),
        ("interface_attach", "interface attach"),
        ("interface_detach", "interface detach"),
        ("resize_prep", "resize"),
        ("resize_finish", "resize"),
        ("resize_confirm", "resize confirm"),
        ("resize_revert", "resize revert"),
        ("shelve_offload", "shelve"),
        ("soft_delete", "delete"),
    ] {
        assert_eq!(failed_step_word(step), Some(expected), "step={step}");
    }
    assert_eq!(failed_step_word("unknown_step"), None);
}
