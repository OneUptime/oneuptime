//! Behavioral coverage for `azure_resource`, `cloud_audit_resources` (AWS/Azure/GCP),
//! `google_cloud_audit`, `sensitive_file_answers`, and `access_log_format`.

use std::collections::BTreeMap;

use chrono::{TimeZone, Utc};
use ou_security::log_parsers::access_log_format::{
    get_access_log_format_error, read_access_log_fields, read_access_log_format,
};
use ou_security::log_parsers::azure_activity::read_entra_export_record;
use ou_security::log_parsers::azure_resource::{
    read_key_vault_audit_record, read_key_vault_caller, read_sql_audit_record,
    read_storage_authorization, read_storage_record, StorageAuthorization,
    SQL_POOLED_CONNECTION_MARKER,
};
use ou_security::log_parsers::cloud_audit_resources::{
    build_catalog_aws_arn, get_azure_top_level_resource_id, get_google_top_level_resource_name,
    is_google_api_service_name, normalize_google_resource_name, read_azure_activity_resource_ids,
    read_azure_resource_log_resource_ids, read_cloud_trail_resource_ids,
    read_google_cloud_audit_resource_ids, CloudTrailPlace,
};
use ou_security::log_parsers::google_cloud_audit::{read_google_cloud_audit_entry, AuditEntry};
use ou_security::log_parsers::json::{parse as parse_js, JsObject, JsValue};
use ou_security::log_parsers::sensitive_file_answers::{
    is_sensitive_file_memory_needed, merge_sensitive_file_memory, write_sensitive_file_memory,
    SensitiveFileMemory, SensitiveFileSiteMemory,
};
use ou_security::log_parsers::sensitive_file_probe::SensitiveFileAnswer;
use ou_security::log_parsers::web_attack::{
    WebAttackKind, WEB_ATTACK_KIND_ATTRIBUTE, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};

fn js_obj(val: Value) -> JsObject {
    match parse_js(&val.to_string()) {
        Some(JsValue::Object(obj)) => obj,
        _ => JsObject::default(),
    }
}

#[test]
fn azure_resource_key_vault_storage_and_sql_cover_all_branches() {
    let vault_id =
        "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.KeyVault/vaults/kv-prod";
    // Key Vault signature status mapping + caller claim fallback order + token challenge skip
    for (sig, expect_some) in [
        ("OK", true),
        ("Created", true),
        ("Accepted", true),
        ("No Content", true),
        ("Unauthorized", true),
        ("Forbidden", true),
        ("Not Found", false),
        ("Conflict", false),
        ("Too Many Requests", false),
        ("Weird", false),
    ] {
        let rec = js_obj(json!({
            "resourceId": vault_id,
            "operationName": "SecretGet",
            "resultSignature": sig,
            "identity": { "claims": { "oid": "oid-1" } },
            "properties": { "id": "https://kv-prod.vault.azure.net/secrets/db-pass/" }
        }));
        let parsed = read_key_vault_audit_record(&rec);
        assert_eq!(parsed.is_some(), expect_some, "kv sig {sig}");
    }
    // Caller claims: upn, unique_name, appid, missing
    assert_eq!(
        read_key_vault_caller(&js_obj(
            json!({ "identity": { "claim": { "upn": "a@b.com" } } })
        )),
        "a@b.com"
    );
    assert_eq!(
        read_key_vault_caller(&js_obj(
            json!({ "identity": { "claims": { "appid": "app-1" } } })
        )),
        "app-1"
    );
    assert_eq!(read_key_vault_caller(&js_obj(json!({}))), "");
    // 401 token challenge without caller is skipped
    assert!(read_key_vault_audit_record(&js_obj(json!({
        "resourceId": vault_id,
        "operationName": "Authentication",
        "properties": { "httpStatusCode": 401 }
    })))
    .is_none());
    // Refused with caller + Delete/Backup/AccessChange
    assert!(read_key_vault_audit_record(&js_obj(json!({
        "resourceId": vault_id,
        "operationName": "SecretDelete",
        "properties": { "httpStatusCode": 200 }
    })))
    .is_some());

    // Storage authorizations & static website skip & Entra requester claims
    let st_id = "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/stprod/blobServices/default";
    for (val, expected) in [
        (
            json!({ "identity": { "type": "Anonymous" } }),
            StorageAuthorization::Anonymous,
        ),
        (
            json!({ "identity": { "type": "DelegationSAS" } }),
            StorageAuthorization::SharedAccessSignature,
        ),
        (
            json!({ "identity": { "type": "AccountKey" } }),
            StorageAuthorization::AccountKey,
        ),
        (
            json!({ "identity": { "type": "OAuth" } }),
            StorageAuthorization::EntraId,
        ),
        (
            json!({ "identity": { "type": "Custom" } }),
            StorageAuthorization::Other,
        ),
        (
            json!({ "statusText": "AnonymousSuccess" }),
            StorageAuthorization::Anonymous,
        ),
        (
            json!({ "statusText": "SASSuccess" }),
            StorageAuthorization::SharedAccessSignature,
        ),
        (json!({}), StorageAuthorization::Other),
    ] {
        assert_eq!(read_storage_authorization(&js_obj(val)), expected);
    }
    // Static website ($web & .web.core.) anonymous reads are skipped
    assert!(read_storage_record(&js_obj(json!({
        "resourceId": st_id,
        "operationName": "GetBlob",
        "statusCode": 200,
        "identity": { "type": "Anonymous" },
        "uri": "https://stprod.z13.web.core.windows.net/index.html"
    })))
    .is_none());
    assert!(read_storage_record(&js_obj(json!({
        "resourceId": st_id,
        "operationName": "GetBlob",
        "statusCode": 200,
        "identity": { "type": "Anonymous", "properties": { "objectKey": "/stprod/$web/app.js" } }
    })))
    .is_none());
    // Entra ID ACL change without IP + SAS write + refused without statusText
    let st_acl = read_storage_record(&js_obj(json!({
        "resourceId": st_id,
        "operationName": "SetContainerACL",
        "statusCode": 200,
        "identity": {
            "type": "OAuth",
            "requester": { "upn": "alice@corp.example" },
            "properties": { "objectKey": "/stprod/private" }
        }
    })));
    assert!(st_acl
        .as_ref()
        .is_some_and(|r| r.principal_user == "alice@corp.example"));
    assert!(read_storage_record(&js_obj(json!({
        "resourceId": st_id,
        "category": "StorageWrite",
        "operationName": "PutBlob",
        "statusCode": 201,
        "identity": { "type": "SAS" }
    })))
    .is_some());
    assert!(read_storage_record(&js_obj(json!({
        "resourceId": st_id,
        "operationName": "GetBlob",
        "statusCode": 403,
        "identity": { "type": "AccountKey" }
    })))
    .is_some());

    // Azure SQL: pooled skip, bulk skip, failed/succeeded sign-ins, permission/principal changes
    let sql_id = "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Sql/servers/sql1/databases/appdb";
    assert!(read_sql_audit_record(&js_obj(json!({
        "resourceId": sql_id,
        "properties": {
            "action_id_s": "DBAS",
            "additional_information_s": SQL_POOLED_CONNECTION_MARKER
        }
    })))
    .is_none());
    assert!(read_sql_audit_record(&js_obj(json!({
        "resourceId": sql_id,
        "properties": {
            "action_id": "LGIS",
            "server_principal_name": "sa",
            "database_name": "appdb",
            "client_ip": "198.51.100.5"
        }
    })))
    .is_some());
    assert!(read_sql_audit_record(&js_obj(json!({
        "resourceId": sql_id,
        "properties": { "action_name": "BATCH COMPLETED", "succeeded": true }
    })))
    .is_none());
    assert!(read_sql_audit_record(&js_obj(json!({
        "resourceId": sql_id,
        "properties": {
            "action_name": "GRANT",
            "succeeded": "true",
            "session_server_principal_name": "dba",
            "target_database_principal_name": "bob",
            "schema_name": "dbo",
            "object_name": "secrets",
            "event_time": "2026-02-01T12:00:00Z"
        }
    })))
    .is_some());
    assert!(read_sql_audit_record(&js_obj(json!({
        "resourceId": sql_id,
        "properties": {
            "action_name": "SELECT",
            "succeeded": "false",
            "database_principal_name": "eve",
            "server_instance_name": "sql1"
        }
    })))
    .is_some());
}

#[test]
fn cloud_audit_resources_aws_azure_and_gcp_cover_rules_and_templates() {
    // CloudTrail resource ID extraction across diverse AWS services + direct catalog ARN coverage
    let aws_events = vec![
        json!({ "eventSource": "ec2.amazonaws.com", "eventName": "RunInstances", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "volumeId": "vol-12345678", "natGatewayId": "nat-12345678", "transitGatewayId": "tgw-12345678", "vpnConnectionId": "vpn-12345678" } }),
        json!({ "eventSource": "elasticloadbalancing.amazonaws.com", "eventName": "ModifyLoadBalancerAttributes", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "loadBalancerName": "classic-lb" } }),
        json!({ "eventSource": "directconnect.amazonaws.com", "eventName": "DeleteConnection", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "connectionId": "dxcon-12345678" } }),
        json!({ "eventSource": "cloudfront.amazonaws.com", "eventName": "UpdateDistribution", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "id": "E1234567890AB" } }),
        json!({ "eventSource": "route53.amazonaws.com", "eventName": "DeleteHealthCheck", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "healthCheckId": "hc-1" } }),
        json!({ "eventSource": "network-firewall.amazonaws.com", "eventName": "UpdateFirewallPolicy", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "firewallName": "fw-prod" } }),
        json!({ "eventSource": "elasticfilesystem.amazonaws.com", "eventName": "PutFileSystemPolicy", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "fileSystemId": "fs-12345678" } }),
        json!({ "eventSource": "fsx.amazonaws.com", "eventName": "UpdateFileSystem", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "fileSystemId": "fs-45678901" } }),
        json!({ "eventSource": "ecs.amazonaws.com", "eventName": "UpdateService", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "cluster": "prod", "service": "api" } }),
        json!({ "eventSource": "rds.amazonaws.com", "eventName": "ModifyDBInstance", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "dBInstanceIdentifier": "ProdDB", "dBClusterIdentifier": "ProdCluster" } }),
        json!({ "eventSource": "dynamodb.amazonaws.com", "eventName": "UpdateTable", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "tableName": "orders" } }),
        json!({ "eventSource": "kms.amazonaws.com", "eventName": "ScheduleKeyDeletion", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "keyId": "11111111-1111-4111-8111-111111111111" } }),
        json!({ "eventSource": "glue.amazonaws.com", "eventName": "UpdateJob", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "jobName": "etl-1" } }),
        json!({ "eventSource": "events.amazonaws.com", "eventName": "PutRule", "awsRegion": "us-east-1", "recipientAccountId": "111122223333", "requestParameters": { "name": "rule-1", "eventBusName": "default" } }),
    ];
    for ev in aws_events {
        let ids = read_cloud_trail_resource_ids(&js_obj(ev.clone()));
        assert!(!ids.is_empty(), "event {ev}");
    }

    let place = CloudTrailPlace {
        region: "us-east-1".to_owned(),
        account_id: "111122223333".to_owned(),
    };
    for (ns, dims, rtype) in [
        (
            "AWS/ApplicationELB",
            vec![("LoadBalancer", "app/a/1")],
            "AWS::ElasticLoadBalancingV2::LoadBalancer",
        ),
        (
            "AWS/NetworkELB",
            vec![("LoadBalancer", "net/n/1")],
            "AWS::ElasticLoadBalancingV2::LoadBalancer",
        ),
        (
            "AWS/GatewayELB",
            vec![("LoadBalancer", "gwy/g/1")],
            "AWS::ElasticLoadBalancingV2::LoadBalancer",
        ),
        (
            "AWS/GlobalAccelerator",
            vec![("Accelerator", "acc-1")],
            "AWS::GlobalAccelerator::Accelerator",
        ),
        (
            "AWS/AppRunner",
            vec![("ServiceName", "web"), ("ServiceID", "id-1")],
            "AWS::AppRunner::Service",
        ),
        (
            "AWS/ElasticBeanstalk",
            vec![("EnvironmentName", "env1"), ("ApplicationName", "app1")],
            "AWS::ElasticBeanstalk::Environment",
        ),
        (
            "AWS/Lambda",
            vec![("FunctionName", "fn1")],
            "AWS::Lambda::Function",
        ),
        (
            "AWS/States",
            vec![(
                "StateMachineArn",
                "arn:aws:states:us-east-1:111122223333:stateMachine:sm1",
            )],
            "AWS::StepFunctions::StateMachine",
        ),
        (
            "AWS/DocDB",
            vec![("DBInstanceIdentifier", "d1")],
            "AWS::DocDB::DBInstance",
        ),
        (
            "AWS/DocDB",
            vec![("DBClusterIdentifier", "dc1")],
            "AWS::DocDB::DBCluster",
        ),
        (
            "AWS/Neptune",
            vec![("DBInstanceIdentifier", "n1")],
            "AWS::Neptune::DBInstance",
        ),
        (
            "AWS/Neptune",
            vec![("DBClusterIdentifier", "nc1")],
            "AWS::Neptune::DBCluster",
        ),
    ] {
        let owned: Vec<(String, String)> = dims
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        assert!(
            build_catalog_aws_arn(ns, &owned, &place, rtype).is_some(),
            "{ns}/{rtype}"
        );
    }

    // Azure activity & case-insensitive resourceId
    let az_sub =
        "/subscriptions/sub-1/providers/Microsoft.Authorization/roleAssignments/ra1/sub/child";
    assert_eq!(
        get_azure_top_level_resource_id(az_sub).as_deref(),
        Some("/subscriptions/sub-1/providers/Microsoft.Authorization/roleAssignments/ra1")
    );
    assert!(get_azure_top_level_resource_id("/subscriptions/sub-1").is_none());
    let az_res = read_azure_resource_log_resource_ids(&js_obj(json!({
        "ResourceId": "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/st1/blobServices/default"
    })));
    assert_eq!(az_res.len(), 2);
    let az_act = read_azure_activity_resource_ids(&js_obj(json!({
        "properties": {
            "ResourceId": "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1"
        }
    })));
    assert_eq!(az_act.len(), 1);

    // GCP helpers: service name, Knative namespaces, GKE zones->locations, top-level, monitored templates
    assert!(is_google_api_service_name("compute.googleapis.com"));
    assert!(!is_google_api_service_name(".googleapis.com"));
    assert!(!is_google_api_service_name("Bad.googleapis.com"));

    let mut labels = BTreeMap::new();
    labels.insert("project_id".to_owned(), "my-proj".to_owned());
    labels.insert("location".to_owned(), "us-central1".to_owned());
    assert_eq!(
        normalize_google_resource_name(
            "run.googleapis.com",
            "namespaces/12345/services/web",
            &labels
        )
        .as_deref(),
        Some("projects/my-proj/locations/us-central1/services/web")
    );
    assert!(normalize_google_resource_name(
        "compute.googleapis.com",
        "namespaces/12345/services/web",
        &labels
    )
    .is_none());
    assert_eq!(
        normalize_google_resource_name(
            "container.googleapis.com",
            "projects/12345/zones/us-central1-a/clusters/c1",
            &labels
        )
        .as_deref(),
        Some("projects/my-proj/locations/us-central1-a/clusters/c1")
    );
    assert_eq!(
        get_google_top_level_resource_name("projects/p/global/urlMaps/u/rules/r").as_deref(),
        Some("projects/p/global/urlMaps/u")
    );
    assert!(get_google_top_level_resource_name("other/p/x").is_none());
    assert!(get_google_top_level_resource_name("projects/p/global").is_none());

    // Monitored resource templates: cloudsql before_colon/after_colon, alloydb project, redis path, string_value escaping
    let empty_payload = JsObject::default();
    let gcp_sql = read_google_cloud_audit_resource_ids(
        &js_obj(json!({
            "resource": {
                "type": "cloudsql_database",
                "labels": {
                    "project_id": "my-proj",
                    "database_id": r#"string_value:"my-proj:prod\"db""#
                }
            }
        })),
        &empty_payload,
    );
    assert!(gcp_sql
        .iter()
        .any(|s| s.contains("//cloudsql.googleapis.com/projects/my-proj/instances/")));

    let gcp_alloy = read_google_cloud_audit_resource_ids(
        &js_obj(json!({
            "resource": {
                "type": "alloydb.googleapis.com/Instance",
                "labels": {
                    "resource_container": "projects/my-proj",
                    "location": "us-east1",
                    "cluster_id": "c1",
                    "instance_id": "i1"
                }
            }
        })),
        &empty_payload,
    );
    assert_eq!(
        gcp_alloy,
        vec![
            "//alloydb.googleapis.com/projects/my-proj/locations/us-east1/clusters/c1/instances/i1"
        ]
    );

    let gcp_redis = read_google_cloud_audit_resource_ids(
        &js_obj(json!({
            "resource": {
                "type": "redis_instance",
                "labels": {
                    "project_id": "my-proj",
                    "region": "us-east1",
                    "instance_id": "projects/my-proj/locations/us-east1/instances/r1"
                }
            }
        })),
        &empty_payload,
    );
    assert_eq!(
        gcp_redis,
        vec!["//redis.googleapis.com/projects/my-proj/locations/us-east1/instances/r1"]
    );
}

#[test]
fn sensitive_file_memory_merge_and_access_log_formats() {
    let now = 1_770_000_000_000i64;
    let mut into = SensitiveFileMemory {
        now,
        sites: BTreeMap::new(),
        is_changed: false,
    };
    let mut from = SensitiveFileMemory {
        now,
        sites: BTreeMap::new(),
        is_changed: false,
    };
    let mut site_a = SensitiveFileSiteMemory {
        not_found_at: Some(now - 5000),
        seen_at: now - 1000,
        ..SensitiveFileSiteMemory::default()
    };
    site_a.own_page_sizes.insert(1024, now - 4000);
    site_a
        .undecided
        .entry(2048)
        .or_default()
        .insert("/.env".to_owned(), now - 3000);
    site_a
        .served
        .entry(512)
        .or_default()
        .insert("/.git/config".to_owned(), now - 2000);
    into.sites.insert("svc-a|app.example".to_owned(), site_a);

    let mut site_a2 = SensitiveFileSiteMemory {
        not_found_at: Some(now - 1000),
        seen_at: now,
        ..SensitiveFileSiteMemory::default()
    };
    site_a2.own_page_sizes.insert(1024, now - 500);
    site_a2
        .undecided
        .entry(2048)
        .or_default()
        .insert("/.env".to_owned(), now - 500);
    site_a2
        .served
        .entry(512)
        .or_default()
        .insert("/.git/config".to_owned(), now - 500);
    from.sites.insert("svc-a|app.example".to_owned(), site_a2);
    from.sites.insert(
        "svc-b|app.example".to_owned(),
        SensitiveFileSiteMemory {
            not_found_at: Some(now),
            seen_at: now,
            ..SensitiveFileSiteMemory::default()
        },
    );

    merge_sensitive_file_memory(&mut into, &from);
    assert_eq!(into.sites.len(), 2);
    assert_eq!(
        into.sites["svc-a|app.example"].not_found_at,
        Some(now - 1000)
    );
    assert_eq!(
        into.sites["svc-a|app.example"].own_page_sizes[&1024],
        now - 500
    );
    let written = write_sensitive_file_memory(&into);
    assert!(written["sites"]["svc-a|app.example"].is_object());

    let mut ev = NormalizedEvent {
        time: Utc
            .timestamp_millis_opt(now)
            .single()
            .unwrap_or_else(Utc::now),
        ..NormalizedEvent::default()
    };
    ev.attributes.insert(
        WEB_ATTACK_KIND_ATTRIBUTE.to_owned(),
        Value::String(WebAttackKind::SensitiveFile.as_str().to_owned()),
    );
    ev.attributes.insert(
        WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE.to_owned(),
        Value::String(SensitiveFileAnswer::Unconfirmed.as_str().to_owned()),
    );
    assert!(is_sensitive_file_memory_needed(&[ev]));

    // Access log format coverage: error messages, escape=json masking
    assert!(get_access_log_format_error(&"x".repeat(5000)).is_some());
    assert!(get_access_log_format_error("log_format x '$remote_addr").is_some());
    assert!(get_access_log_format_error("plain text without vars").is_some());
    assert!(get_access_log_format_error("log_format x '$status $request';").is_some());
    assert!(get_access_log_format_error("log_format x '$remote_addr$http_user_agent';").is_some());
    assert!(get_access_log_format_error("%ci:%cp [%tr] %ft %b/%s %ST %B").is_some());

    let json_fmt = read_access_log_format(
        r#"log_format j escape=json '{"ip":"$remote_addr","req":"$request","status":$status,"ua":"$http_user_agent"}';"#,
    );
    assert!(json_fmt.as_ref().is_ok_and(Option::is_some));
    if let Ok(Some(fmt)) = json_fmt {
        let fields = read_access_log_fields(
            r#"{"ip":"198.51.100.1","req":"GET /a\"b HTTP/1.1","status":200,"ua":"curl"}"#,
            &fmt,
        );
        assert!(fields.is_some());
    }
}

#[test]
fn google_cloud_audit_login_read_filter_and_entra_export_categories() {
    // Unknown logName drops non-refused read methods (`is_read_method`), keeps write methods,
    // and routes Google login service events (success, failure, logout dropped).
    let make_audit = |log_name: &str, payload: Value| {
        let entry = js_obj(json!({
            "logName": log_name,
            "insertId": "ins-1",
            "timestamp": "2026-10-30T10:00:00Z",
            "protoPayload": payload
        }));
        let payload_obj = js_obj(payload);
        AuditEntry {
            entry,
            payload: payload_obj,
            log_name: log_name.to_owned(),
        }
    };

    let read_unknown = make_audit(
        "",
        json!({
            "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
            "serviceName": "storage.googleapis.com",
            "methodName": "storage.buckets.get",
            "authenticationInfo": { "principalEmail": "alice@acme.test" }
        }),
    );
    assert!(read_google_cloud_audit_entry(&read_unknown, "").is_none());

    let login_ok = make_audit(
        "",
        json!({
            "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
            "serviceName": "login.googleapis.com",
            "methodName": "google.login.LoginService.loginSuccess",
            "authenticationInfo": { "principalEmail": "alice@acme.test" },
            "requestMetadata": { "callerIp": "203.0.113.5" }
        }),
    );
    let ok_reading = read_google_cloud_audit_entry(&login_ok, "");
    assert!(ok_reading.as_ref().is_some_and(|r| {
        r.class_uid == 3002
            && r.status_name == "Success"
            && r.message == "Google sign-in for alice@acme.test from 203.0.113.5"
    }));

    let login_fail = make_audit(
        "",
        json!({
            "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
            "serviceName": "login.googleapis.com",
            "methodName": "google.login.LoginService.loginFailure",
            "authenticationInfo": { "principalEmail": "alice@acme.test" },
            "requestMetadata": { "callerIp": "203.0.113.5" }
        }),
    );
    let fail_reading = read_google_cloud_audit_entry(&login_fail, "");
    assert!(fail_reading.as_ref().is_some_and(|r| {
        r.class_uid == 3002
            && r.status_name == "Failure"
            && r.message == "Failed Google sign-in for alice@acme.test from 203.0.113.5"
    }));

    let logout = make_audit(
        "",
        json!({
            "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
            "serviceName": "login.googleapis.com",
            "methodName": "google.login.LoginService.logout",
            "authenticationInfo": { "principalEmail": "alice@acme.test" }
        }),
    );
    assert!(read_google_cloud_audit_entry(&logout, "").is_none());

    // Entra ID diagnostic export categories: NonInteractiveUserSignInLogs (success skipped, failure kept),
    // ServicePrincipalSignInLogs (failure kept), AuditLogs, UserRiskEvents, RiskyUsers, unknown dropped.
    assert!(read_entra_export_record(&js_obj(json!({
        "category": "NonInteractiveUserSignInLogs",
        "resultType": "0",
        "properties": { "id": "ni-ok", "status": { "errorCode": 0 } }
    })))
    .is_none());

    let ni_fail = read_entra_export_record(&js_obj(json!({
        "category": "NonInteractiveUserSignInLogs",
        "resultType": "50126",
        "properties": {
            "id": "ni-fail",
            "createdDateTime": "2026-10-30T10:00:00Z",
            "userPrincipalName": "alice@acme.test",
            "status": { "errorCode": 50126, "failureReason": "Invalid password" }
        }
    })));
    assert!(ni_fail
        .as_ref()
        .is_some_and(|r| r.status_name == "Failure" && r.principal_user == "alice@acme.test"));

    let sp_fail = read_entra_export_record(&js_obj(json!({
        "category": "ServicePrincipalSignInLogs",
        "resultType": "7000215",
        "properties": {
            "id": "sp-fail",
            "createdDateTime": "2026-10-30T10:00:00Z",
            "servicePrincipalName": "ci-bot",
            "status": { "errorCode": 7000215 }
        }
    })));
    assert!(sp_fail
        .as_ref()
        .is_some_and(|r| r.status_name == "Failure" && r.principal_user == "ci-bot"));

    let audit_rec = read_entra_export_record(&js_obj(json!({
        "category": "AuditLogs",
        "properties": {
            "id": "aud-1",
            "activityDisplayName": "Update user",
            "activityDateTime": "2026-10-30T10:00:00Z",
            "result": "success"
        }
    })));
    assert!(audit_rec
        .as_ref()
        .is_some_and(|r| r.message.contains("Update user")));

    let user_risk = read_entra_export_record(&js_obj(json!({
        "category": "UserRiskEvents",
        "properties": {
            "id": "risk-1",
            "riskEventType": "impossibleTravel",
            "riskState": "atRisk",
            "riskLevel": "high",
            "userPrincipalName": "alice@acme.test",
            "detectedDateTime": "2026-10-30T10:00:00Z"
        }
    })));
    assert!(user_risk.is_some());

    let risky_user = read_entra_export_record(&js_obj(json!({
        "category": "RiskyUsers",
        "properties": {
            "id": "ru-1",
            "riskState": "atRisk",
            "riskLevel": "medium",
            "userDisplayName": "Alice",
            "riskLastUpdatedDateTime": "2026-10-30T10:00:00Z"
        }
    })));
    assert!(risky_user.is_some());

    assert!(read_entra_export_record(&js_obj(json!({
        "category": "UnknownCategory",
        "properties": {}
    })))
    .is_none());
}
