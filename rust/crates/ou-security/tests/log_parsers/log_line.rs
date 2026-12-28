//! What every event takes from its log row (`SecurityLogContainerHost.test.ts`,
//! `SecurityLogCloudResourceAndFunction.test.ts`, `SecurityLogNetworkDevice.test.ts`): the
//! container host, the cloud resource and function, the network device, the record the log
//! was sent under.

use ou_security::log_parsers::log_line::{
    cut_text, read_log_cloud_resource, read_log_container_host, read_log_function,
    read_log_network_device, MAX_LOG_FUNCTION_NAME_LENGTH, NETWORK_DEVICE_ID_ATTRIBUTE,
    NETWORK_DEVICE_NAME_ATTRIBUTE, SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE,
    SECURITY_LOG_DOCKER_HOST_ATTRIBUTE, SECURITY_LOG_FUNCTION_ATTRIBUTE,
    SECURITY_LOG_PODMAN_HOST_ATTRIBUTE, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE,
    SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE, SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY,
    SECURITY_LOG_ROW_FUNCTION_KEY,
};
use ou_security::log_parsers::{
    parse_security_log_line, SecurityLogLine, SECURITY_LOG_FORMAT_ATTRIBUTE,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Map, Value};

use super::common::{log_line_attrs, ssh_lines};

const SERVICE_ID: &str = "0192f1a0-0000-7000-8000-0000000000aa";
const FUNCTION_ARN: &str = "arn:aws:lambda:us-east-1:111122223333:function:checkout";
const DEVICE_ID: &str = "0192f1a0-0000-7000-8000-0000000000dd";
const DEVICE_NAME: &str = "HQ Firewall";

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn text<'a>(event: &'a NormalizedEvent, key: &str) -> Option<&'a str> {
    event.attributes.get(key).and_then(Value::as_str)
}

// ---------------------------------------------------------------------------
// A Docker or Podman host's own security events (#9628)
// ---------------------------------------------------------------------------

fn container_line(body: &str, runtime: &str, host: &str) -> Vec<NormalizedEvent> {
    parse_security_log_line(&SecurityLogLine {
        resource_id: Some(SERVICE_ID.to_owned()),
        resource_type: Some("OpenTelemetry".to_owned()),
        ..log_line_attrs(
            body,
            json!({
                "resource.host.name": host,
                "resource.container.runtime": runtime,
                "resource.container.name": "nginx",
            }),
        )
    })
}

#[test]
fn a_docker_containers_line_names_its_docker_host() {
    assert_eq!(
        read_log_container_host(&map(json!({
            "resource.host.name": "build-1",
            "resource.container.runtime": "docker",
        }))),
        map(json!({ SECURITY_LOG_DOCKER_HOST_ATTRIBUTE: "build-1" }))
    );
}

#[test]
fn a_podman_containers_line_names_its_podman_host() {
    assert_eq!(
        read_log_container_host(&map(json!({
            "resource.host.name": "edge-1",
            "resource.container.runtime": "podman",
        }))),
        map(json!({ SECURITY_LOG_PODMAN_HOST_ATTRIBUTE: "edge-1" }))
    );
}

#[test]
fn reads_the_attributes_without_the_resource_prefix_and_any_casing_of_the_runtime() {
    assert_eq!(
        read_log_container_host(&map(json!({
            "host.name": "build-1",
            "container.runtime": "Docker",
        }))),
        map(json!({ SECURITY_LOG_DOCKER_HOST_ATTRIBUTE: "build-1" }))
    );
}

#[test]
fn trims_the_host_name() {
    assert_eq!(
        read_log_container_host(&map(json!({
            "resource.host.name": "  build-1  ",
            "resource.container.runtime": "docker",
        }))),
        map(json!({ SECURITY_LOG_DOCKER_HOST_ATTRIBUTE: "build-1" }))
    );
}

#[test]
fn names_no_container_host_for_what_is_none() {
    for attributes in [
        json!({ "resource.host.name": "web-1" }),
        json!({ "resource.host.name": "node-1", "resource.container.runtime": "containerd" }),
        json!({ "resource.host.name": "node-1", "resource.container.runtime": "docker-desktop" }),
        json!({ "resource.container.runtime": "docker" }),
        json!({ "resource.host.name": " ", "resource.container.runtime": "docker" }),
        json!({ "resource.host.name": "build-1", "resource.container.runtime": "constructor" }),
        json!({}),
    ] {
        assert!(
            read_log_container_host(&map(attributes.clone())).is_empty(),
            "{attributes}"
        );
    }
}

#[test]
fn a_failed_ssh_sign_in_on_a_docker_host_carries_the_host() {
    let events = container_line(ssh_lines::FAILED_PASSWORD_INVALID_USER, "docker", "build-1");

    assert!(!events.is_empty());

    for event in &events {
        assert_eq!(
            text(event, SECURITY_LOG_DOCKER_HOST_ATTRIBUTE),
            Some("build-1")
        );
        assert_eq!(text(event, SECURITY_LOG_PODMAN_HOST_ATTRIBUTE), None);
        // It keeps the service the line was filed under too.
        assert_eq!(
            text(event, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE),
            Some(SERVICE_ID)
        );
        assert_eq!(
            text(event, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE),
            Some("OpenTelemetry")
        );
    }
}

#[test]
fn on_a_podman_host_under_podmans_attribute() {
    let events = container_line(ssh_lines::FAILED_PASSWORD_ROOT, "podman", "edge-1");

    assert_eq!(
        text(&events[0], SECURITY_LOG_PODMAN_HOST_ATTRIBUTE),
        Some("edge-1")
    );
    assert_eq!(text(&events[0], SECURITY_LOG_DOCKER_HOST_ATTRIBUTE), None);
}

#[test]
fn a_line_of_no_container_carries_no_container_host() {
    let events = parse_security_log_line(&log_line_attrs(
        ssh_lines::FAILED_PASSWORD_ROOT,
        json!({ "host.name": "web-1" }),
    ));

    assert_eq!(text(&events[0], SECURITY_LOG_DOCKER_HOST_ATTRIBUTE), None);
    assert_eq!(text(&events[0], SECURITY_LOG_PODMAN_HOST_ATTRIBUTE), None);
}

// ---------------------------------------------------------------------------
// A cloud resource's and a function's events (#9779, #9780)
// ---------------------------------------------------------------------------

#[test]
fn the_rows_keys_are_the_ones_the_pages_filter_on() {
    assert_eq!(
        SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY,
        "resource.cloud.resource_id"
    );
    assert_eq!(SECURITY_LOG_ROW_FUNCTION_KEY, "resource.faas.name");
}

#[test]
fn a_lines_cloud_resource_exactly_as_it_carried_it() {
    assert_eq!(
        read_log_cloud_resource(&map(
            json!({ SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: FUNCTION_ARN })
        )),
        map(json!({ SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE: FUNCTION_ARN }))
    );

    // A resource whose metrics do not name it in full keeps its stand-in.
    assert_eq!(
        read_log_cloud_resource(&map(json!({
            SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: "  AWS/AppRunner ServiceName=checkout ServiceID=abc  "
        }))),
        map(json!({
            SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE: "AWS/AppRunner ServiceName=checkout ServiceID=abc"
        }))
    );
}

#[test]
fn an_azure_id_is_kept_by_its_key_in_lower_case() {
    let id = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Web/sites/orders-func";

    for stamped in [id.to_owned(), id.to_uppercase(), format!("{id}/")] {
        assert_eq!(
            read_log_cloud_resource(&map(
                json!({ SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: stamped })
            )),
            map(json!({ SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE: id.to_lowercase() }))
        );
    }
}

#[test]
fn names_no_cloud_resource_for_what_is_none() {
    for attributes in [
        json!({}),
        json!({ SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: "  " }),
        json!({ SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: 42 }),
        json!({ "cloud.resource_id": FUNCTION_ARN }),
        json!({ SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: format!("arn:aws:s3:::{}", "a".repeat(2100)) }),
    ] {
        assert!(
            read_log_cloud_resource(&map(attributes.clone())).is_empty(),
            "{attributes}"
        );
    }
}

#[test]
fn a_lines_function_by_the_faas_name_ingest_stamped_on_it() {
    assert_eq!(
        read_log_function(&map(json!({ SECURITY_LOG_ROW_FUNCTION_KEY: " checkout " }))),
        map(json!({ SECURITY_LOG_FUNCTION_ATTRIBUTE: "checkout" }))
    );
}

#[test]
fn names_no_function_for_what_is_none() {
    for attributes in [
        json!({}),
        json!({ "faas.name": "checkout" }),
        json!({ SECURITY_LOG_ROW_FUNCTION_KEY: "" }),
        json!({ SECURITY_LOG_ROW_FUNCTION_KEY: "f".repeat(MAX_LOG_FUNCTION_NAME_LENGTH + 1) }),
    ] {
        assert!(
            read_log_function(&map(attributes.clone())).is_empty(),
            "{attributes}"
        );
    }
}

#[test]
fn a_databases_streamed_log_carries_its_cloud_resource_and_no_function() {
    let database = "arn:aws:rds:us-east-1:111122223333:db:orders-db";
    let events = parse_security_log_line(&SecurityLogLine {
        resource_id: Some(SERVICE_ID.to_owned()),
        resource_type: Some("OpenTelemetry".to_owned()),
        ..log_line_attrs(
            ssh_lines::FAILED_PASSWORD_INVALID_USER,
            json!({ SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: database }),
        )
    });

    assert!(!events.is_empty());
    assert_eq!(
        text(&events[0], SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE),
        Some(database)
    );
    assert_eq!(text(&events[0], SECURITY_LOG_FUNCTION_ATTRIBUTE), None);
}

#[test]
fn a_functions_line_carries_its_function_beside_its_service() {
    let events = parse_security_log_line(&SecurityLogLine {
        resource_id: Some(SERVICE_ID.to_owned()),
        resource_type: Some("OpenTelemetry".to_owned()),
        ..log_line_attrs(
            ssh_lines::FAILED_PASSWORD_ROOT,
            json!({
                "resource.service.name": "aws-111122223333",
                SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: FUNCTION_ARN,
                "resource.cloud.platform": "aws_lambda",
                SECURITY_LOG_ROW_FUNCTION_KEY: "checkout",
            }),
        )
    });

    for event in &events {
        assert_eq!(
            text(event, SECURITY_LOG_FUNCTION_ATTRIBUTE),
            Some("checkout")
        );
        assert_eq!(
            text(event, SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE),
            Some(FUNCTION_ARN)
        );
        assert_eq!(
            text(event, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE),
            Some(SERVICE_ID)
        );
    }
}

#[test]
fn a_hosts_line_carries_neither() {
    let events = parse_security_log_line(&log_line_attrs(
        ssh_lines::FAILED_PASSWORD_ROOT,
        json!({ "resource.host.name": "web-1" }),
    ));

    assert_eq!(
        text(&events[0], SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE),
        None
    );
    assert_eq!(text(&events[0], SECURITY_LOG_FUNCTION_ATTRIBUTE), None);
}

// ---------------------------------------------------------------------------
// A network device's own events
// ---------------------------------------------------------------------------

#[test]
fn reads_the_device_a_line_came_from_its_id_and_its_name() {
    assert_eq!(
        read_log_network_device(&map(json!({
            NETWORK_DEVICE_ID_ATTRIBUTE: DEVICE_ID,
            NETWORK_DEVICE_NAME_ATTRIBUTE: DEVICE_NAME,
        }))),
        map(
            json!({ NETWORK_DEVICE_ID_ATTRIBUTE: DEVICE_ID, NETWORK_DEVICE_NAME_ATTRIBUTE: DEVICE_NAME })
        )
    );
}

#[test]
fn trims_both() {
    assert_eq!(
        read_log_network_device(&map(json!({
            NETWORK_DEVICE_ID_ATTRIBUTE: format!("  {DEVICE_ID} "),
            NETWORK_DEVICE_NAME_ATTRIBUTE: format!("  {DEVICE_NAME}  "),
        }))),
        map(
            json!({ NETWORK_DEVICE_ID_ATTRIBUTE: DEVICE_ID, NETWORK_DEVICE_NAME_ATTRIBUTE: DEVICE_NAME })
        )
    );
}

#[test]
fn an_id_without_a_name_is_the_device_all_the_same() {
    for attributes in [
        json!({ NETWORK_DEVICE_ID_ATTRIBUTE: DEVICE_ID }),
        json!({ NETWORK_DEVICE_ID_ATTRIBUTE: DEVICE_ID, NETWORK_DEVICE_NAME_ATTRIBUTE: "   " }),
    ] {
        assert_eq!(
            read_log_network_device(&map(attributes)),
            map(json!({ NETWORK_DEVICE_ID_ATTRIBUTE: DEVICE_ID }))
        );
    }
}

#[test]
fn names_no_device_for_what_is_none() {
    for attributes in [
        json!({ "host.name": "web-03" }),
        json!({ NETWORK_DEVICE_ID_ATTRIBUTE: "router-1" }),
        json!({ NETWORK_DEVICE_ID_ATTRIBUTE: "" }),
        json!({ NETWORK_DEVICE_ID_ATTRIBUTE: 42 }),
        json!({ NETWORK_DEVICE_NAME_ATTRIBUTE: DEVICE_NAME }),
    ] {
        assert!(
            read_log_network_device(&map(attributes.clone())).is_empty(),
            "{attributes}"
        );
    }
}

#[test]
fn a_name_longer_than_any_devices_is_cut_never_dropped() {
    let device = read_log_network_device(&map(json!({
        NETWORK_DEVICE_ID_ATTRIBUTE: DEVICE_ID,
        NETWORK_DEVICE_NAME_ATTRIBUTE: "f".repeat(5000),
    })));
    let name = device
        .get(NETWORK_DEVICE_NAME_ATTRIBUTE)
        .and_then(Value::as_str)
        .unwrap_or("");

    assert_eq!(
        device
            .get(NETWORK_DEVICE_ID_ATTRIBUTE)
            .and_then(Value::as_str),
        Some(DEVICE_ID)
    );
    assert!(name.chars().count() <= 255);
    assert!(name.starts_with("fff"));
}

#[test]
fn an_ssh_sign_in_on_the_device_carries_the_device_in_its_attributes_not_its_observables() {
    let events = parse_security_log_line(&log_line_attrs(
        ssh_lines::FAILED_PASSWORD_INVALID_USER,
        json!({
            NETWORK_DEVICE_ID_ATTRIBUTE: DEVICE_ID,
            NETWORK_DEVICE_NAME_ATTRIBUTE: DEVICE_NAME,
            "syslog.source_ip": "192.0.2.1",
        }),
    ));

    assert!(!events.is_empty());

    for event in &events {
        assert_eq!(
            text(event, SECURITY_LOG_FORMAT_ATTRIBUTE),
            Some("ssh-sign-in")
        );
        assert_eq!(text(event, NETWORK_DEVICE_ID_ATTRIBUTE), Some(DEVICE_ID));
        assert_eq!(
            text(event, NETWORK_DEVICE_NAME_ATTRIBUTE),
            Some(DEVICE_NAME)
        );
        assert!(!event
            .observables
            .iter()
            .any(|o| o == DEVICE_NAME || o == DEVICE_ID));
    }
}

#[test]
fn a_text_is_cut_to_javascripts_length_half_an_astral_character_as_utf8_writes_it() {
    assert_eq!(cut_text("abcdef", 6), "abcdef");
    assert_eq!(cut_text("abcdef", 4), "abc…");
    assert_eq!(cut_text("ééééé", 3), "éé…");
    // JavaScript keeps the first half of the emoji the cut falls inside; UTF-8 holds it as
    // U+FFFD, and the text stays four of JavaScript's characters.
    assert_eq!(cut_text("ab😀cd", 4), "ab\u{fffd}…");
    assert_eq!(cut_text("a😀cd", 4), "a😀…");
}
