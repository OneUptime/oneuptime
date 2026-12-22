//! Parity and coverage suite for `ou_security::log_parsers::openstack_audit` (#16237):
//! Keystone auth / role assignments / identity changes, `audit.http.response` API calls,
//! Neutron security group rules open to the world (single & bulk), Glance public images,
//! and pure helper edge cases.

use super::common::{log_line, log_line_attrs};
use ou_security::log_parsers::json::JsValue;
use ou_security::log_parsers::openstack_audit::{
    describe_openstack_part, describe_openstack_project, describe_openstack_user,
    find_json_object_end, is_openstack_keystone_id, is_openstack_port_in_rule,
    is_openstack_rule_open_to_world, is_openstack_uuid, openstack_audit_attribute,
    openstack_audit_signal, parse, read_openstack_audit_notification,
    read_openstack_notification_time, read_openstack_part_of_path,
};
use serde_json::{json, Value};

const CADF_URI: &str = "http://schemas.dmtf.org/cloud/audit/1.0/event";
const SAMPLE_UUID: &str = "11111111-2222-3333-4444-555555555555";
const KEYSTONE_ID: &str = "24bdcff1aab8474895dbaac509793de1";

fn notif(event_type: &str, payload: Value) -> String {
    format!(
        "2026-10-30 10:00:00.123 123 INFO oslo.messaging.notification.{event_type} {}",
        json!({
            "message_id": "msg-1",
            "event_type": event_type,
            "timestamp": "2026-10-30 10:00:00.123456",
            "payload": payload
        })
    )
}

#[test]
fn openstack_audit_pure_helpers_cover_uuids_times_json_bounds_and_path_parts() {
    assert!(is_openstack_uuid(SAMPLE_UUID));
    assert!(!is_openstack_uuid("not-a-uuid"));
    assert!(!is_openstack_uuid("11111111x2222-3333-4444-555555555555"));
    assert!(!is_openstack_uuid("11111111-2222-3333-4444-55555555555g"));
    assert!(is_openstack_keystone_id(SAMPLE_UUID));
    assert!(is_openstack_keystone_id(KEYSTONE_ID));
    assert!(!is_openstack_keystone_id("alice"));

    // find_json_object_end with nested objects, escaped quotes, and unbalanced input
    let s = r#"prefix {"a":"x\"y{z}","b":{"c":1}} tail"#;
    let start = s.find('{').unwrap_or(0);
    assert_eq!(find_json_object_end(s, start), s.rfind('}'));
    assert!(find_json_object_end(r#"{"unclosed":1"#, 0).is_none());

    // Notification time formats (space-separated, Z, +02:00, -05:00, invalid/overlong/non-string)
    assert!(read_openstack_notification_time(Some(&JsValue::String(
        "2026-10-30 10:00:00.123".to_string()
    )))
    .is_some());
    assert!(read_openstack_notification_time(Some(&JsValue::String(
        "2026-10-30T10:00:00+02:00".to_string()
    )))
    .is_some());
    assert!(read_openstack_notification_time(Some(&JsValue::String(
        "2026-10-30T10:00:00-05:00".to_string()
    )))
    .is_some());
    assert!(read_openstack_notification_time(Some(&JsValue::String("".to_string()))).is_none());
    assert!(read_openstack_notification_time(Some(&JsValue::String("x".repeat(70)))).is_none());
    assert!(read_openstack_notification_time(Some(&JsValue::Number(123.0))).is_none());
    assert!(read_openstack_notification_time(None).is_none());

    assert!(read_openstack_audit_notification("").is_none());
    assert!(read_openstack_audit_notification(r#"{"other":1}"#).is_none());
    assert!(read_openstack_audit_notification(r#"{"event_type":"x""#).is_none());

    // Path part parsing & descriptions
    for (segment, expected_noun, expected_kind) in [
        ("servers", "instance", Some("Instance")),
        ("volumes", "volume", Some("Volume")),
        ("snapshots", "snapshot", Some("Snapshot")),
        ("backups", "backup", Some("Backup")),
        ("images", "image", Some("Image")),
        ("networks", "network", Some("Network")),
        ("subnets", "subnet", Some("Subnet")),
        ("routers", "router", Some("Router")),
        ("floatingips", "floating IP", Some("FloatingIp")),
        ("ports", "port", None),
        ("security-groups", "security group", None),
        ("security-group-rules", "security group rule", None),
        ("attachments", "volume attachment", None),
        ("os-services", "compute service", None),
    ] {
        let path = format!("/v2.1/{segment}/{SAMPLE_UUID}/action");
        let parsed = read_openstack_part_of_path(&path);
        assert!(parsed.is_some(), "expected path part for {segment}");
        if let Some((part, id)) = parsed {
            assert_eq!(part.noun, expected_noun);
            assert_eq!(part.kind, expected_kind);
            assert_eq!(id, SAMPLE_UUID);
        }
    }
    assert!(read_openstack_part_of_path("/v2.1/servers/not-uuid").is_none());
    assert_eq!(
        describe_openstack_part("Instance", "web-1"),
        "instance web-1"
    );
    assert_eq!(describe_openstack_part("Custom", "x"), "Custom x");
    assert_eq!(
        describe_openstack_user(KEYSTONE_ID),
        format!("user {KEYSTONE_ID}")
    );
    assert_eq!(describe_openstack_project("p1"), "project p1");

    assert!(is_openstack_port_in_rule(22, None, None));
    assert!(is_openstack_port_in_rule(22, Some(20), Some(25)));
    assert!(!is_openstack_port_in_rule(80, Some(20), Some(25)));
    assert!(is_openstack_port_in_rule(22, Some(22), None));
    assert!(is_openstack_port_in_rule(22, None, Some(22)));
}

#[test]
fn openstack_audit_keystone_auth_role_assignments_and_identity_changes() {
    // 1. identity.authenticate: success, failure, pending/empty skipped, initiator fallbacks & bare Keystone ID
    let auth_ok = parse(&log_line_attrs(
        &notif(
            "identity.authenticate",
            json!({
                "typeURI": CADF_URI,
                "outcome": "success",
                "eventTime": "2026-10-30T10:00:00Z",
                "initiator": {
                    "id": KEYSTONE_ID,
                    "host": { "address": "198.51.100.40" },
                    "request_id": "req-1"
                },
                "target": { "typeURI": "service/security/account", "id": "t1", "name": "keystone" },
                "reason": { "reasonCode": 200, "reasonType": "HTTP" }
            }),
        ),
        json!({ "resource.openstack.cloud.name": "prod-eu" }),
    ));
    assert_eq!(auth_ok.len(), 1);
    assert_eq!(auth_ok[0].status_name, "Success");
    assert!(auth_ok[0].message.contains("signed in to OpenStack"));
    // Bare Keystone ID is prefixed with "user " in observables
    assert!(auth_ok[0]
        .observables
        .iter()
        .any(|o| o == &format!("user {KEYSTONE_ID}")));

    // Pending & empty outcome skipped
    assert!(parse(&log_line(&notif(
        "identity.authenticate",
        json!({ "typeURI": CADF_URI, "outcome": "pending" })
    )))
    .is_empty());
    assert!(parse(&log_line(&notif(
        "identity.authenticate",
        json!({ "typeURI": CADF_URI })
    )))
    .is_empty());

    // Initiator with "unknown" falls back to line attributes & "Someone" when absent
    let auth_attr = parse(&log_line_attrs(
        &notif(
            "identity.authenticate",
            json!({
                "typeURI": CADF_URI,
                "outcome": "failure",
                "initiator": { "user_id": "unknown", "username": "unknown" }
            }),
        ),
        json!({
            "openstack.user_id": "u-attr",
            "openstack.user_name": "attr-alice",
            "openstack.request_id": "req-attr"
        }),
    ));
    assert_eq!(auth_attr.len(), 1);
    assert_eq!(auth_attr[0].principal_user, "attr-alice");

    let auth_anon = parse(&log_line(&notif(
        "identity.authenticate",
        json!({ "typeURI": CADF_URI, "outcome": "failure" }),
    )));
    assert!(auth_anon[0]
        .message
        .starts_with("Someone failed to sign in"));

    // 2. identity.role_assignment.created / deleted: domain, system, group, inherited_to_projects
    let ra_dom = parse(&log_line(&notif(
        "identity.role_assignment.created",
        json!({
            "typeURI": CADF_URI,
            "action": "created.role_assignment",
            "outcome": "success",
            "role": "admin-role",
            "domain": "dom-1",
            "group": "grp-1",
            "inherited_to_projects": true,
            "initiator": { "user_name": "ops", "user_id": "u-ops" }
        }),
    )));
    assert_eq!(ra_dom.len(), 1);
    assert!(ra_dom[0]
        .message
        .contains("group grp-1 on domain dom-1, and every project under it"));
    assert_eq!(
        ra_dom[0]
            .attributes
            .get(openstack_audit_attribute::TARGET_TYPE)
            .and_then(Value::as_str),
        Some("domain")
    );

    let ra_sys = parse(&log_line(&notif(
        "identity.role_assignment.deleted",
        json!({
            "typeURI": CADF_URI,
            "action": "deleted.role_assignment",
            "outcome": "success",
            "role": "reader"
        }),
    )));
    assert_eq!(ra_sys.len(), 1);
    assert_eq!(ra_sys[0].activity_name, "Revoke Privileges");
    assert!(ra_sys[0]
        .message
        .contains("took role reader from someone on the system"));

    // 3. identity.<resource>.<operation>: user, project, high-value colon-prefixed trust, empty resource_info
    let id_user = parse(&log_line(&notif(
        "identity.user.created",
        json!({
            "typeURI": CADF_URI,
            "resource_info": "u-new",
            "initiator": { "username": "admin" }
        }),
    )));
    assert_eq!(id_user.len(), 1);
    assert_eq!(id_user[0].class_uid, 3001);
    assert_eq!(id_user[0].target_user, "u-new");
    assert_eq!(id_user[0].status_name, "Success");

    let id_proj = parse(&log_line(&notif(
        "identity.project.deleted",
        json!({
            "typeURI": CADF_URI,
            "outcome": "failure",
            "target": { "id": "proj-9" }
        }),
    )));
    assert_eq!(id_proj.len(), 1);
    assert_eq!(id_proj[0].status_name, "Failure");
    assert_eq!(id_proj[0].target_resource, "project proj-9");

    let id_trust = parse(&log_line(&notif(
        "identity.OS-TRUST:trust.created",
        json!({ "typeURI": CADF_URI, "action": "create.trust" }),
    )));
    assert_eq!(id_trust.len(), 1);
    assert_eq!(id_trust[0].severity_name, "Medium");
    assert!(id_trust[0].message.contains("created trust"));

    // Malformed identity event_type without operation is ignored
    assert!(parse(&log_line(&notif(
        "identity.onlytwo",
        json!({ "typeURI": CADF_URI })
    )))
    .is_empty());
}

#[test]
fn openstack_audit_http_api_security_groups_glance_and_driver_gating() {
    // 1. audit.http.response: mutating call on server UUID, 403 refused read, routine read skipped,
    //    internal /os-server-external-events skipped, fallback to target.typeURI and raw path
    let api_mut = parse(&log_line(&notif(
        "audit.http.response",
        json!({
            "typeURI": CADF_URI,
            "action": "delete",
            "outcome": "success",
            "requestPath": format!("/v2.1/servers/{SAMPLE_UUID}?force=true"),
            "initiator": { "username": "alice", "project_id": "proj-1", "host": { "address": "203.0.113.8" } }
        }),
    )));
    assert_eq!(api_mut.len(), 1);
    assert_eq!(api_mut[0].severity_name, "Informational");
    assert!(api_mut[0]
        .message
        .contains(&format!("instance {SAMPLE_UUID}")));

    let api_403 = parse(&log_line(&notif(
        "audit.http.response",
        json!({
            "typeURI": CADF_URI,
            "action": "read/list",
            "outcome": "failure",
            "requestPath": "/v3/credentials",
            "reason": { "reasonCode": "403", "reasonType": "HTTP" },
            "target": { "typeURI": "service/security/credentials" }
        }),
    )));
    assert_eq!(api_403.len(), 1);
    assert_eq!(api_403[0].severity_name, "Medium");
    assert!(api_403[0].message.contains("was refused read/list"));
    assert!(api_403[0].message.contains("(403)"));

    // Routine read (200) and /os-server-external-events and pending are skipped
    assert!(parse(&log_line(&notif(
        "audit.http.response",
        json!({ "typeURI": CADF_URI, "action": "read", "outcome": "success", "requestPath": "/v2.1/servers" })
    )))
    .is_empty());
    assert!(parse(&log_line(&notif(
        "audit.http.response",
        json!({ "typeURI": CADF_URI, "action": "create", "outcome": "success", "requestPath": "/v2.1/os-server-external-events" })
    )))
    .is_empty());

    // Fallback to raw path when no part and no target.typeURI
    let api_raw = parse(&log_line(&notif(
        "audit.http.response",
        json!({ "typeURI": CADF_URI, "action": "update", "outcome": "success", "requestPath": "/v2/custom" }),
    )));
    assert_eq!(api_raw.len(), 1);
    assert_eq!(api_raw[0].target_resource, "/v2/custom");

    // 2. security_group_rule.create.end: bulk array with sensitive range, string port, non-sensitive 443,
    //    all ports (empty prefix), ICMP (non-port protocol), and skipped egress / restricted CIDR
    let sg_bulk = parse(&log_line_attrs(
        &notif(
            "security_group_rule.create.end",
            json!({
                "security_group_rules": [
                    {
                        "security_group_id": "sg-1",
                        "direction": "ingress",
                        "protocol": "tcp",
                        "port_range_min": 20,
                        "port_range_max": 25,
                        "remote_ip_prefix": "::/0"
                    },
                    {
                        "security_group_id": "sg-2",
                        "direction": "ingress",
                        "protocol": "tcp",
                        "port_range_min": "5432",
                        "port_range_max": "5432",
                        "remote_ip_prefix": ""
                    },
                    {
                        "security_group_id": "sg-3",
                        "direction": "ingress",
                        "protocol": "tcp",
                        "port_range_min": 443,
                        "port_range_max": 443,
                        "remote_ip_prefix": "0.0.0.0/0",
                        "tenant_id": "ten-1"
                    },
                    {
                        "security_group_id": "sg-4",
                        "direction": "ingress",
                        "protocol": "icmp",
                        "remote_ip_prefix": "0.0.0.0/0"
                    },
                    {
                        "security_group_id": "sg-5",
                        "direction": "ingress",
                        "remote_ip_prefix": "0.0.0.0/0"
                    },
                    {
                        "security_group_id": "sg-egress",
                        "direction": "egress",
                        "remote_ip_prefix": "0.0.0.0/0"
                    },
                    {
                        "security_group_id": "sg-scoped",
                        "direction": "ingress",
                        "remote_ip_prefix": "10.0.0.0/8"
                    },
                    "not-an-object"
                ]
            }),
        ),
        json!({ "openstack.user_name": "netadmin" }),
    ));
    assert_eq!(sg_bulk.len(), 5);
    assert_eq!(sg_bulk[0].severity_name, "High");
    assert_eq!(sg_bulk[0].target_port, 22);
    assert!(sg_bulk[0].message.contains("on ports 20 to 25"));
    assert_eq!(sg_bulk[0].event_uid, "openstack-audit:msg-1:0");
    assert_eq!(sg_bulk[1].target_port, 5432);
    assert!(sg_bulk[1].message.contains("to anywhere on port 5432"));
    assert_eq!(sg_bulk[2].severity_name, "Informational");
    assert_eq!(
        sg_bulk[2]
            .attributes
            .get(openstack_audit_attribute::SIGNAL)
            .and_then(Value::as_str),
        Some(openstack_audit_signal::SECURITY_GROUP_OPEN)
    );
    assert!(sg_bulk[3].message.contains("for icmp"));
    assert!(sg_bulk[4].message.contains("on every port"));
    assert_eq!(sg_bulk[4].severity_name, "High");

    // Empty rules payload -> empty
    assert!(parse(&log_line(&notif(
        "security_group_rule.create.end",
        json!({})
    )))
    .is_empty());

    // Direct is_openstack_rule_open_to_world checks
    let closed_rule = ou_security::log_parsers::json::parse(
        r#"{"direction":"ingress","remote_group_id":"sg-peer","remote_ip_prefix":"0.0.0.0/0"}"#,
    );
    if let Some(JsValue::Object(obj)) = closed_rule {
        assert!(!is_openstack_rule_open_to_world(&obj));
    }

    // 3. Glance public images: create, update, activate vs private / unknown verb skipped
    for (ev_type, verb) in [
        ("image.create", "created"),
        ("image.update", "changed"),
        ("image.activate", "activated"),
    ] {
        let img = parse(&log_line(&notif(
            ev_type,
            json!({
                "id": "img-1",
                "name": "ubuntu-24",
                "owner": "proj-1",
                "visibility": "public"
            }),
        )));
        assert_eq!(img.len(), 1);
        assert!(img[0]
            .message
            .contains(&format!("{verb} public image ubuntu-24")));
        assert_eq!(
            img[0]
                .attributes
                .get(openstack_audit_attribute::SIGNAL)
                .and_then(Value::as_str),
            Some(openstack_audit_signal::IMAGE_PUBLIC)
        );
    }
    // Image with empty name & empty owner falls back to ID
    let img_min = parse(&log_line(&notif(
        "image.create",
        json!({ "id": "img-only", "visibility": "public" }),
    )));
    assert_eq!(img_min[0].target_resource, "image img-only");
    assert!(parse(&log_line(&notif(
        "image.create",
        json!({ "id": "img-2", "visibility": "private" })
    )))
    .is_empty());
    assert!(parse(&log_line(&notif(
        "image.delete",
        json!({ "id": "img-3", "visibility": "public" })
    )))
    .is_empty());

    // 4. Driver gating via openstack.logger attribute, raw JSON at byte 0, unknown CADF & non-CADF
    let raw_json = json!({
        "event_type": "identity.authenticate",
        "payload": { "typeURI": CADF_URI, "outcome": "success", "initiator": { "username": "raw" } }
    })
    .to_string();
    assert_eq!(parse(&log_line(&raw_json)).len(), 1);
    assert!(parse(&log_line_attrs(
        &raw_json,
        json!({ "openstack.logger": "nova.compute" })
    ))
    .is_empty());
    assert_eq!(
        parse(&log_line_attrs(
            &raw_json,
            json!({ "openstack.logger": "oslo.messaging.notification.identity.authenticate" })
        ))
        .len(),
        1
    );
    assert!(parse(&log_line("no json braces at all")).is_empty());
    assert!(parse(&log_line(&notif(
        "other.cadf",
        json!({ "typeURI": CADF_URI })
    )))
    .is_empty());
    assert!(parse(&log_line(&notif("other.plain", json!({})))).is_empty());
}
