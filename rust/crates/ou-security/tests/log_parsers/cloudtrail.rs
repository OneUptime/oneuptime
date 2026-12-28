//! `CloudTrailLogParser.test.ts` and the CloudTrail half of `CloudAuditResources.test.ts`:
//! the calls a security team looks at become events, about the resources the call was made
//! on, by the ARNs their rows keep.

use std::time::Instant;

use chrono::SecondsFormat;
use ou_security::log_parsers::cloud_audit_resources::{
    build_catalog_aws_arn, build_inventory_aws_arn, is_cloud_front_distribution_id,
    is_ec2_resource_id, is_kms_key_id, normalize_aws_arn, read_cloud_trail_resource_ids,
    read_lambda_function_name, read_sqs_queue_url, CloudTrailPlace, EC2_RESOURCE_ID_KINDS,
    MAX_CLOUD_AUDIT_RESOURCE_IDS,
};
use ou_security::log_parsers::cloudtrail::{
    is_security_relevant_cloud_trail_record, parse, read_cloud_trail_actor,
};
use ou_security::log_parsers::json::{parse as parse_json, JsObject, JsValue};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};

use super::common::{log_line, log_line_with};

/// `cloudTrailRecord(overrides)`: one record, as CloudTrail writes it.
pub fn cloud_trail_record(overrides: Value) -> Value {
    let mut base = json!({
        "eventVersion": "1.09",
        "userIdentity": {
            "type": "IAMUser",
            "principalId": "AIDAEXAMPLE",
            "arn": "arn:aws:iam::111122223333:user/alice",
            "accountId": "111122223333",
            "userName": "alice",
        },
        "eventTime": "2026-10-19T09:58:00Z",
        "eventSource": "iam.amazonaws.com",
        "eventName": "CreateAccessKey",
        "awsRegion": "us-east-1",
        "sourceIPAddress": "198.51.100.30",
        "userAgent": "aws-cli/2.17",
        "requestParameters": { "userName": "alice" },
        "responseElements": null,
        "requestID": "5d2c7f0e-0000-0000-0000-000000000001",
        "eventID": "8f1c2e3d-0000-0000-0000-000000000001",
        "readOnly": false,
        "eventType": "AwsApiCall",
        "managementEvent": true,
        "recipientAccountId": "111122223333",
        "eventCategory": "Management",
    });

    if let (Value::Object(base), Value::Object(overrides)) = (&mut base, overrides) {
        for (key, value) in overrides {
            // `undefined` in Node's fixture: the field is left out.
            if value == json!("__undefined__") {
                base.remove(&key);
            } else {
                base.insert(key, value);
            }
        }
    }

    base
}

const UNDEFINED: &str = "__undefined__";

fn parse_document(document: &Value) -> Vec<NormalizedEvent> {
    parse(&log_line(&document.to_string()))
}

fn object(record: &Value) -> JsObject {
    match parse_json(&record.to_string()) {
        Some(JsValue::Object(object)) => object,
        _ => JsObject::default(),
    }
}

fn console_login_without_mfa() -> Value {
    cloud_trail_record(json!({
        "eventSource": "signin.amazonaws.com",
        "eventName": "ConsoleLogin",
        "readOnly": UNDEFINED,
        "responseElements": { "ConsoleLogin": "Success" },
        "additionalEventData": { "MFAUsed": "No", "LoginTo": "https://console.aws.amazon.com/" },
        "eventType": "AwsConsoleSignIn",
    }))
}

fn text<'a>(event: &'a NormalizedEvent, key: &str) -> Option<&'a str> {
    event.attributes.get(key).and_then(Value::as_str)
}

#[test]
fn an_access_key_created_is_an_api_activity_event_about_the_caller() {
    let events = parse_document(&cloud_trail_record(json!({})));

    assert_eq!(events.len(), 1);

    let event = &events[0];

    assert_eq!(event.class_uid, 6003);
    assert_eq!(event.class_name, "API Activity");
    assert_eq!(event.activity_name, "CreateAccessKey");
    assert_eq!(event.status_name, "Success");
    assert_eq!(event.severity_name, "Informational");
    assert_eq!(event.principal_user, "arn:aws:iam::111122223333:user/alice");
    assert_eq!(event.principal_ip, "198.51.100.30");
    assert_eq!(event.target_host, "111122223333");
    assert_eq!(event.target_resource, "iam.amazonaws.com CreateAccessKey");
    assert_eq!(
        event.message,
        "arn:aws:iam::111122223333:user/alice called CreateAccessKey on iam.amazonaws.com"
    );
    assert_eq!(event.vendor_name, "AWS");
    assert_eq!(event.product_name, "AWS CloudTrail");
    assert_eq!(
        event.event_uid,
        "cloudtrail:8f1c2e3d-0000-0000-0000-000000000001"
    );
    assert_eq!(
        event.time.to_rfc3339_opts(SecondsFormat::Millis, true),
        "2026-10-19T09:58:00.000Z"
    );
    assert_eq!(text(event, "eventSource"), Some("iam.amazonaws.com"));
    assert_eq!(text(event, "eventName"), Some("CreateAccessKey"));
    assert_eq!(text(event, "userIdentity.type"), Some("IAMUser"));
}

#[test]
fn a_console_sign_in_is_an_authentication_event_with_what_the_mfa_rule_reads() {
    let events = parse_document(&console_login_without_mfa());
    let event = &events[0];

    assert_eq!(event.class_name, "Authentication");
    assert_eq!(event.activity_name, "Logon");
    assert_eq!(event.status_name, "Success");
    assert_eq!(
        event.message,
        "AWS console sign-in for arn:aws:iam::111122223333:user/alice from 198.51.100.30"
    );
    assert_eq!(text(event, "additionalEventData.MFAUsed"), Some("No"));
    assert_eq!(
        text(event, "responseElements.ConsoleLogin"),
        Some("Success")
    );
}

#[test]
fn a_failed_console_sign_in_is_a_low_failure() {
    let events = parse_document(&cloud_trail_record(json!({
        "eventSource": "signin.amazonaws.com",
        "eventName": "ConsoleLogin",
        "responseElements": { "ConsoleLogin": "Failure" },
        "errorMessage": "Failed authentication",
    })));

    assert_eq!(events[0].status_name, "Failure");
    assert_eq!(events[0].severity_name, "Low");
    assert!(events[0].message.starts_with("Failed AWS console sign-in"));
}

#[test]
fn a_refused_call_is_a_failure_even_when_it_only_read() {
    let events = parse_document(&cloud_trail_record(json!({
        "eventSource": "ec2.amazonaws.com",
        "eventName": "DescribeInstances",
        "readOnly": true,
        "errorCode": "Client.UnauthorizedOperation",
    })));

    assert_eq!(events[0].status_name, "Failure");
    assert_eq!(
        events[0].message,
        "arn:aws:iam::111122223333:user/alice called DescribeInstances on ec2.amazonaws.com (Client.UnauthorizedOperation)"
    );
    assert_eq!(
        text(&events[0], "errorCode"),
        Some("Client.UnauthorizedOperation")
    );
}

#[test]
fn a_call_from_inside_aws_names_the_service_as_the_host_not_an_address() {
    let events = parse_document(&cloud_trail_record(json!({
        "sourceIPAddress": "cloudformation.amazonaws.com",
    })));

    assert_eq!(events[0].principal_ip, "");
    assert_eq!(events[0].principal_host, "cloudformation.amazonaws.com");
}

#[test]
fn what_is_kept_and_what_is_not() {
    let cases = [
        ("a change by a person", cloud_trail_record(json!({})), true),
        (
            "a read",
            cloud_trail_record(json!({ "eventName": "ListUsers", "readOnly": true })),
            false,
        ),
        (
            "a read refused",
            cloud_trail_record(
                json!({ "eventName": "ListUsers", "readOnly": true, "errorCode": "AccessDenied" }),
            ),
            true,
        ),
        ("a console sign-in", console_login_without_mfa(), true),
        (
            "anything the root user does",
            cloud_trail_record(
                json!({ "readOnly": true, "userIdentity": { "type": "Root", "arn": "arn:aws:iam::111122223333:root" } }),
            ),
            true,
        ),
        (
            "a service acting for itself",
            cloud_trail_record(
                json!({ "userIdentity": { "type": "AWSService", "invokedBy": "autoscaling.amazonaws.com" } }),
            ),
            false,
        ),
        (
            "a call a service made for someone",
            cloud_trail_record(
                json!({ "userIdentity": { "type": "AssumedRole", "invokedBy": "cloudformation.amazonaws.com" } }),
            ),
            false,
        ),
        (
            "a data event that worked",
            cloud_trail_record(
                json!({ "eventSource": "s3.amazonaws.com", "eventName": "GetObject", "eventCategory": "Data" }),
            ),
            false,
        ),
        (
            "a data event that was refused",
            cloud_trail_record(
                json!({ "eventSource": "s3.amazonaws.com", "eventName": "GetObject", "eventCategory": "Data", "errorCode": "AccessDenied" }),
            ),
            true,
        ),
        (
            "a record that does not say whether it changed anything",
            cloud_trail_record(json!({ "readOnly": UNDEFINED })),
            false,
        ),
        (
            "readOnly written as text",
            cloud_trail_record(json!({ "readOnly": "false" })),
            true,
        ),
    ];

    for (name, record, kept) in cases {
        assert_eq!(
            is_security_relevant_cloud_trail_record(&object(&record)),
            kept,
            "{name}"
        );
        assert_eq!(!parse_document(&record).is_empty(), kept, "{name}");
    }
}

#[test]
fn a_cloudtrail_file_of_records_gives_one_event_per_record_worth_keeping() {
    let events = parse_document(&json!({
        "Records": [
            cloud_trail_record(json!({ "eventID": "a" })),
            cloud_trail_record(json!({ "eventID": "b", "eventName": "ListUsers", "readOnly": true })),
            cloud_trail_record(json!({ "eventID": "c", "eventSource": "cloudtrail.amazonaws.com", "eventName": "StopLogging" })),
        ],
    }));

    assert_eq!(
        events
            .iter()
            .map(|e| e.event_uid.as_str())
            .collect::<Vec<_>>(),
        vec!["cloudtrail:a", "cloudtrail:c"]
    );
}

#[test]
fn a_record_without_an_event_id_is_named_after_its_log_record_and_place() {
    let events = parse(&log_line_with(
        &json!({ "Records": [cloud_trail_record(json!({ "eventID": UNDEFINED }))] }).to_string(),
        json!({}),
        "0192f1a0-0000-7000-8000-0000000000ff",
    ));

    assert_eq!(
        events[0].event_uid,
        "log:0192f1a0-0000-7000-8000-0000000000ff:0"
    );
}

#[test]
fn who_made_a_call_in_the_order_a_person_would_name_them() {
    assert_eq!(
        read_cloud_trail_actor(&object(&cloud_trail_record(json!({})))),
        "arn:aws:iam::111122223333:user/alice"
    );
    assert_eq!(
        read_cloud_trail_actor(&object(&json!({ "userIdentity": { "userName": "bob" } }))),
        "bob"
    );
    assert_eq!(
        read_cloud_trail_actor(&object(&json!({
            "userIdentity": { "sessionContext": { "sessionIssuer": { "userName": "deploy-role" } } }
        }))),
        "deploy-role"
    );
    assert_eq!(
        read_cloud_trail_actor(&object(
            &json!({ "userIdentity": { "principalId": "AROAEXAMPLE:x" } })
        )),
        "AROAEXAMPLE:x"
    );
}

#[test]
fn lines_that_are_not_cloudtrail_are_no_event() {
    for body in [
        String::new(),
        "eventSource but not json".to_owned(),
        json!({ "eventSource": "x" }).to_string(),
        json!({ "Records": "not a list" }).to_string(),
        json!({ "Records": [1, "two", null] }).to_string(),
        r#"{"eventSource":"iam.amazonaws.com""#.to_owned(),
    ] {
        assert!(parse(&log_line(&body)).is_empty(), "{body}");
    }
}

// ---------------------------------------------------------------------------
// CloudAuditResources.test.ts: readCloudTrailResourceIds
// ---------------------------------------------------------------------------

/// Every record of `CloudAuditResourceFixtures.ts` and of the suite's own cases, with the ARNs
/// Node's readCloudTrailResourceIds read from it.
#[test]
fn every_record_names_the_resources_node_names_in_its_order() {
    let mut checked = 0;

    for raw in include_str!("../fixtures/log_parsers/cloudtrail_resource_ids.jsonl").lines() {
        let Ok(case) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let name = case.get("name").and_then(Value::as_str).unwrap_or("?");
        let record = match case
            .get("record")
            .and_then(Value::as_str)
            .and_then(parse_json)
        {
            Some(JsValue::Object(record)) => record,
            _ => JsObject::default(),
        };
        let expected: Vec<String> = case
            .get("ids")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();

        assert_eq!(read_cloud_trail_resource_ids(&record), expected, "{name}");
        checked += 1;
    }

    assert!(checked > 50);
}

#[test]
fn at_most_a_handful_however_many_it_names() {
    let items: Vec<Value> = (0..30)
        .map(|index| json!({ "instanceId": format!("i-0123456789abcd{index:03x}") }))
        .collect();
    let record = cloud_trail_record(json!({
        "eventSource": "ec2.amazonaws.com",
        "eventName": "TerminateInstances",
        "requestParameters": { "instancesSet": { "items": items } },
    }));

    assert_eq!(
        read_cloud_trail_resource_ids(&object(&record)).len(),
        MAX_CLOUD_AUDIT_RESOURCE_IDS
    );
}

#[test]
fn a_record_that_nests_without_end_is_read_to_a_bound_quickly() {
    let mut nested = JsObject::new();
    nested.insert(
        "instanceId".to_owned(),
        JsValue::String("i-0123456789abcdef0".to_owned()),
    );

    for _ in 0..300 {
        let mut outer = JsObject::new();
        outer.insert("next".to_owned(), JsValue::Object(nested));
        outer.insert(
            "sibling".to_owned(),
            JsValue::Array(vec![
                JsValue::Number(1.0),
                JsValue::Number(2.0),
                JsValue::Number(3.0),
            ]),
        );
        nested = outer;
    }

    let mut wide = JsObject::new();

    for index in 0..20000 {
        let mut value = JsObject::new();
        value.insert("value".to_owned(), JsValue::String(format!("v{index}")));
        let mut deeper = JsObject::new();
        deeper.insert(
            "deeper".to_owned(),
            JsValue::Array(vec![JsValue::Object(value)]),
        );
        wide.insert(format!("field{index}"), JsValue::Object(deeper));
    }

    let mut record = object(&cloud_trail_record(json!({
        "eventSource": "ec2.amazonaws.com",
        "eventName": "ModifyInstanceAttribute",
    })));
    record.insert("requestParameters".to_owned(), JsValue::Object(nested));
    record.insert("responseElements".to_owned(), JsValue::Object(wide));

    let started = Instant::now();
    let ids = read_cloud_trail_resource_ids(&record);

    assert!(ids.is_empty());
    assert!(started.elapsed().as_millis() < 2000);
}

#[test]
fn a_security_groups_a_vpcs_a_subnets_and_an_eks_clusters_arn_are_the_inventorys_own() {
    let place = CloudTrailPlace {
        account_id: "111122223333".to_owned(),
        region: "eu-west-1".to_owned(),
    };

    for (resource_type, id, expected) in [
        (
            "AWS::EC2::SecurityGroup",
            "sg-0123456789abcdef0",
            "arn:aws:ec2:eu-west-1:111122223333:security-group/sg-0123456789abcdef0",
        ),
        (
            "AWS::EC2::VPC",
            "vpc-0123456789abcdef0",
            "arn:aws:ec2:eu-west-1:111122223333:vpc/vpc-0123456789abcdef0",
        ),
        (
            "AWS::EC2::Subnet",
            "subnet-0123456789abcdef0",
            "arn:aws:ec2:eu-west-1:111122223333:subnet/subnet-0123456789abcdef0",
        ),
    ] {
        let kind = EC2_RESOURCE_ID_KINDS
            .iter()
            .find(|kind| kind.resource_type == resource_type);

        assert_eq!(
            kind.and_then(|kind| kind.arn(id, &place)).as_deref(),
            Some(expected)
        );
    }

    assert_eq!(
        build_inventory_aws_arn("eks", "cluster/prod-eks", &place).as_deref(),
        Some("arn:aws:eks:eu-west-1:111122223333:cluster/prod-eks")
    );
    assert_eq!(
        build_catalog_aws_arn(
            "AWS/ECS",
            &[
                ("ClusterName".to_owned(), "prod".to_owned()),
                ("ServiceName".to_owned(), "checkout".to_owned())
            ],
            &place,
            "AWS::ECS::Service",
        )
        .as_deref(),
        Some("arn:aws:ecs:eu-west-1:111122223333:service/prod/checkout")
    );
}

#[test]
fn an_arn_as_the_resource_it_is_of() {
    for (arn, expected) in [
        ("arn:aws:s3:::acme/a/b.pdf", "arn:aws:s3:::acme"),
        ("arn:aws:s3:::acme", "arn:aws:s3:::acme"),
        ("arn:aws:s3:us-east-1:111122223333:accesspoint/inbox", "arn:aws:s3:us-east-1:111122223333:accesspoint/inbox"),
        ("arn:aws:lambda:us-east-1:111122223333:function:Checkout:7", "arn:aws:lambda:us-east-1:111122223333:function:Checkout"),
        ("arn:aws:dynamodb:us-east-1:111122223333:table/Orders/index/ByCustomer", "arn:aws:dynamodb:us-east-1:111122223333:table/Orders"),
        ("arn:aws:dynamodb:us-east-1:111122223333:table/Orders/stream/2026-11-18T10:00:00.000", "arn:aws:dynamodb:us-east-1:111122223333:table/Orders"),
        ("arn:aws:kinesis:us-east-1:111122223333:stream/clicks/consumer/app:1", "arn:aws:kinesis:us-east-1:111122223333:stream/clicks"),
        ("arn:aws:sns:us-east-1:111122223333:alerts:5f1e1a2b-0000-4000-8000-000000000001", "arn:aws:sns:us-east-1:111122223333:alerts"),
        ("arn:aws:logs:us-east-1:111122223333:log-group:/aws/lambda/checkout:*", "arn:aws:logs:us-east-1:111122223333:log-group:/aws/lambda/checkout"),
        ("arn:aws:elasticloadbalancing:us-east-1:111122223333:listener/app/web/50dc6c495c0c9188/f2f7dc8efc522ab2", "arn:aws:elasticloadbalancing:us-east-1:111122223333:loadbalancer/app/web/50dc6c495c0c9188"),
        ("arn:aws:elasticloadbalancing:us-east-1:111122223333:listener-rule/app/web/50dc6c495c0c9188/f2f7dc8efc522ab2/9683b2d02a6cabee", "arn:aws:elasticloadbalancing:us-east-1:111122223333:loadbalancer/app/web/50dc6c495c0c9188"),
        ("arn:aws:elasticloadbalancing:us-east-1:111122223333:targetgroup/web/73e2d6bc24d8a067", "arn:aws:elasticloadbalancing:us-east-1:111122223333:targetgroup/web/73e2d6bc24d8a067"),
    ] {
        assert_eq!(normalize_aws_arn(arn).as_deref(), Some(expected), "{arn}");
    }

    for value in [
        "arn:aws:sts::111122223333:assumed-role/Admin/alice",
        "arn:aws:s3",
        "orders",
        "arn:aws:s3:::my bucket",
    ] {
        assert_eq!(normalize_aws_arn(value), None, "{value}");
    }
}

#[test]
fn names_and_ids_the_way_each_service_writes_them() {
    for (value, expected) in [
        ("Checkout", ("Checkout", "")),
        ("Checkout:prod", ("Checkout", "")),
        (
            "111122223333:function:Checkout",
            ("Checkout", "111122223333"),
        ),
        (
            "111122223333:function:Checkout:7",
            ("Checkout", "111122223333"),
        ),
    ] {
        assert_eq!(
            read_lambda_function_name(value),
            Some((expected.0.to_owned(), expected.1.to_owned())),
            "{value}"
        );
    }

    for value in [
        "arn:aws:lambda:us-east-1:111122223333:function:Checkout".to_owned(),
        "us-east-1.Checkout".to_owned(),
        "12:function:Checkout".to_owned(),
        "a".repeat(65),
        String::new(),
    ] {
        assert_eq!(read_lambda_function_name(&value), None, "{value}");
    }

    for (url, expected) in [
        (
            "https://sqs.eu-west-1.amazonaws.com/111122223333/orders",
            ("orders", "111122223333", "eu-west-1"),
        ),
        (
            "https://queue.amazonaws.com/111122223333/orders",
            ("orders", "111122223333", "us-east-1"),
        ),
        (
            "https://us-west-2.queue.amazonaws.com/111122223333/orders",
            ("orders", "111122223333", "us-west-2"),
        ),
    ] {
        assert_eq!(
            read_sqs_queue_url(url),
            Some((
                expected.0.to_owned(),
                expected.1.to_owned(),
                expected.2.to_owned()
            )),
            "{url}"
        );
    }

    for url in [
        "http://sqs.us-east-1.amazonaws.com/111122223333/orders",
        "https://sqs.us-east-1.amazonaws.com/orders",
        "https://example.com/111122223333/orders",
        "https://sqs.us-east-1.amazonaws.com/111122223333/orders/extra",
    ] {
        assert_eq!(read_sqs_queue_url(url), None, "{url}");
    }

    assert!(is_ec2_resource_id("i-0123abcd", "i-"));
    assert!(is_ec2_resource_id("i-0123456789abcdef0", "i-"));
    assert!(!is_ec2_resource_id("i-0123456789abcdef", "i-"));
    assert!(!is_ec2_resource_id("sg-0123abcd", "i-"));

    assert!(is_kms_key_id("1234abcd-12ab-34cd-56ef-1234567890ab"));
    assert!(is_kms_key_id("mrk-1234abcd12ab34cd56ef1234567890ab"));
    assert!(!is_kms_key_id("alias/payments"));
    assert!(!is_kms_key_id("1234abcd-12ab-34cd-56ef-1234567890aG"));
    assert!(is_cloud_front_distribution_id("E2QWRUHAPOMQZL"));
    assert!(!is_cloud_front_distribution_id("S3-acme-site"));
    assert!(!is_cloud_front_distribution_id("e2qwruhapomqzl"));
}

#[test]
fn a_bucket_made_public_names_the_bucket_among_the_observables_beside_who_made_it_public() {
    let record = cloud_trail_record(json!({
        "eventSource": "s3.amazonaws.com",
        "eventName": "PutBucketPolicy",
        "requestParameters": { "bucketName": "acme-invoices" },
        "resources": [{ "type": "AWS::S3::Bucket", "ARN": "arn:aws:s3:::acme-invoices" }],
    }));
    let events = parse_document(&record);

    assert!(events[0]
        .observables
        .iter()
        .any(|o| o == "arn:aws:s3:::acme-invoices"));
    assert!(events[0]
        .observables
        .iter()
        .any(|o| o == "arn:aws:iam::111122223333:user/alice"));
}
