//! The names OneUptime gives the records that nobody names. The guides and the API reference
//! say what each kind is named after, so a create without a name is taken, whether it is left
//! out or sent empty: over the API, and by the CLI, which sends what it is given and no more.

use crate::support::*;
use ou_cli::CliExitCode;
use ou_schema_ir::pg_tables;
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// A record that is created without a name.
struct Unnamed {
    /// Where the API takes it.
    path: &'static str,
    /// What the CLI calls it. The API reference leaves four connections out, and so does the CLI.
    command: Option<&'static str>,
    sent: Value,
    /// What OneUptime names it.
    name: String,
}

/// What some of the records belong to.
#[derive(Default)]
struct Parents {
    policy: Value,
    case: Value,
    probe: Value,
}

impl Parents {
    async fn create(server: &RealServer) -> TestResult<Self> {
        let status = json!({ "name": "New", "color": "#ff0000", "order": 1, "isNewStatus": true });
        created(server, "security-case-status", status).await?;
        let priority =
            json!({ "name": "Medium", "color": "#ff0000", "order": 1, "isMediumPriority": true });
        created(server, "security-case-priority", priority).await?;
        Ok(Self {
            policy: created(
                server,
                "on-call-duty-policy",
                json!({ "name": "Databases" }),
            )
            .await?,
            case: created(server, "security-case", json!({ "title": "Phishing" })).await?,
            probe: created(server, "probe", json!({ "name": "Office" })).await?,
        })
    }
}

/// Creates a record over the API, and answers its ID.
async fn created(server: &RealServer, path: &str, record: Value) -> TestResult<Value> {
    let (status, mut answer) = create(server, path, record).await?;
    if status != 200 {
        return Err(format!("{path}: {status} {answer}").into());
    }
    Ok(answer["_id"].take())
}

async fn create(server: &RealServer, path: &str, record: Value) -> TestResult<(u16, Value)> {
    let path = format!("/api/{path}");
    let body = json!({ "data": record });
    server.ask(Method::POST, &path, API_KEY, Some(body)).await
}

/// One record of every kind that OneUptime names when nobody does. Each `round` makes others.
fn unnamed(round: u32, parents: &Parents) -> Vec<Unnamed> {
    let of = |path, command, sent, name: &str| Unnamed {
        path,
        command,
        sent,
        name: name.to_string(),
    };
    let is = |path, sent, name: &str| of(path, Some(path), sent, name);
    let account = format!("1234567890{round:02}");
    let secrets = |name: &str, secret: &str| json!({ name: secret }).to_string();
    vec![
        is(
            "network-device",
            json!({ "hostname": format!("core-sw-{round}.example.com") }),
            &format!("core-sw-{round}.example.com"),
        ),
        is(
            "host",
            json!({ "hostIdentifier": format!("web-{round}") }),
            &format!("web-{round}"),
        ),
        is(
            "docker-host",
            json!({ "hostIdentifier": format!("docker-{round}") }),
            &format!("docker-{round}"),
        ),
        is(
            "podman-host",
            json!({ "hostIdentifier": format!("podman-{round}") }),
            &format!("podman-{round}"),
        ),
        is(
            "kubernetes-cluster",
            json!({ "clusterIdentifier": format!("production-{round}") }),
            &format!("production-{round}"),
        ),
        is(
            "rum-application",
            json!({ "appIdentifier": format!("storefront-{round}") }),
            &format!("storefront-{round}"),
        ),
        is(
            "serverless-function",
            json!({ "functionIdentifier": format!("resize-images-{round}") }),
            &format!("resize-images-{round}"),
        ),
        is(
            "cloud-resource",
            json!({ "resourceIdentifier": format!("aws_ecs|{account}|us-east-1") }),
            &format!("AWS ECS · us-east-1 · {account}"),
        ),
        is(
            "xcp-ng-pool",
            json!({ "poolIdentifier": format!("3f2a9c{round:02}-5b7d-4c8e-9f01-23456789abcd") }),
            &format!("Pool 3f2a9c{round:02}"),
        ),
        of(
            "database-server",
            Some("database"),
            json!({
                "dbSystem": "postgresql",
                "serverAddress": format!("orders-{round}.example.com"),
            }),
            &format!("PostgreSQL orders-{round}.example.com:5432"),
        ),
        of(
            "message-queue",
            Some("queue"),
            json!({
                "messagingSystem": "kafka",
                "destinationName": format!("orders.created.{round}"),
            }),
            &format!("orders.created.{round}"),
        ),
        is(
            "cloud-connection",
            json!({
                "provider": "aws",
                "config": { "roleArn": format!("arn:aws:iam::{account}:role/OneUptime") },
                "secrets": "{}",
            }),
            &format!("AWS {account}"),
        ),
        of(
            "llm-observability-connection",
            Some("ai-connection"),
            json!({ "provider": "openai", "secrets": secrets("adminKey", "sk-admin-example-key") }),
            "OpenAI",
        ),
        of(
            "security-blocklist-feed",
            Some("blocklist-feed"),
            json!({ "firewall": "FortiGate" }),
            "FortiGate feed",
        ),
        of(
            "on-call-duty-policy-escalation-rule",
            Some("escalation-rule"),
            json!({ "onCallDutyPolicyId": parents.policy }),
            &format!("Level {round}"),
        ),
        is(
            "security-case-evidence",
            json!({
                "securityCaseId": parents.case,
                "kind": "Link",
                "url": format!("https://example.com/evidence/{round}"),
            }),
            &format!("https://example.com/evidence/{round}"),
        ),
        of(
            "network-controller-connection",
            None,
            json!({
                "provider": "meraki",
                "config": {
                    "organizationId": format!("5492{round}"),
                    "organizationName": format!("Acme {round}"),
                },
                "secrets": secrets("apiKey", &"k".repeat(40)),
            }),
            &format!("Acme {round}"),
        ),
        of(
            "device-management-connection",
            None,
            json!({
                "provider": "esper",
                "config": { "tenant": format!("acme{round}") },
                "secrets": secrets("apiKey", "example-key"),
            }),
            &format!("Esper acme{round}"),
        ),
        of(
            "storage-array-connection",
            None,
            json!({
                "address": format!("https://unisphere-{round}.example.com:8443"),
                "storageSystem": "dell.powermax",
                "username": "monitor",
                "password": "example-password",
                "collectionProbeId": parents.probe,
            }),
            &format!("unisphere-{round}.example.com"),
        ),
        of(
            "xcp-ng-connection",
            None,
            json!({
                "connectionType": "XenOrchestra",
                "address": format!("https://xo-{round}.example.com"),
                "apiToken": "example-token",
                "openMetricsSecret": "example-secret",
                "collectionProbeId": parents.probe,
            }),
            &format!("xo-{round}.example.com"),
        ),
    ]
}

/// Nothing asks for a name that OneUptime gives, and a name that nothing asks for is on the list:
/// the API reference, the Terraform provider, the MCP server, the workflow editor and the help of
/// the CLI all read from the schema what a create has to be given.
#[test]
fn a_name_that_oneuptime_gives_is_asked_for_nowhere() {
    let listed = unnamed(1, &Parents::default());
    let listed = listed.iter().map(|record| format!("/{}", record.path));
    let given = pg_tables().iter().filter(|table| {
        table
            .find_column("name")
            .is_some_and(|name| name.required && name.default_on_create)
    });
    let given = given.filter_map(|table| table.crud_api_path.map(str::to_string));
    assert_eq!(
        given.collect::<BTreeSet<_>>(),
        listed.collect::<BTreeSet<_>>()
    );
}

/// Issue #18710.
#[tokio::test(flavor = "multi_thread")]
async fn a_record_that_nobody_names_is_named_as_its_guide_says() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let parents = Parents::create(&server).await?;
    let mut wrong = Vec::new();

    let no_names = [None, Some(Value::Null), Some(json!("")), Some(json!("  "))];
    for (round, no_name) in (1..).zip(no_names) {
        for record in unnamed(round, &parents) {
            let mut sent = record.sent;
            if let Some(no_name) = &no_name {
                sent["name"] = no_name.clone();
            }
            let (status, answer) = create(&server, record.path, sent.clone()).await?;
            if (status, &answer["name"]) != (200, &json!(record.name)) {
                wrong.push(format!("{} {sent}: {status} {answer}", record.path));
            }
        }
    }

    server.forget_sent();
    for record in unnamed(5, &parents) {
        let Some(command) = record.command else {
            continue;
        };
        let data = record.sent.to_string();
        let out = server.cli(&[command, "create", "--data", &data]).await;
        let answer: Value = serde_json::from_str(&out.stdout).unwrap_or_default();
        if out.exit_code != CliExitCode::Success || answer["name"] != record.name {
            wrong.push(format!("oneuptime {command} create --data {data}: {out:?}"));
        }
        let sent = server.bodies("POST", &format!("/api/{}", record.path));
        assert_eq!(sent, [json!({ "data": record.sent })], "{command}");
    }

    // With nothing to name it after, it is not the name that is missing.
    for record in unnamed(6, &parents) {
        let (_, answer) = create(&server, record.path, json!({})).await?;
        let refusal = answer["error"].as_str().unwrap_or_default();
        if refusal.starts_with("name is required") {
            wrong.push(format!("{} {{}}: {answer}", record.path));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A device is named before anything reads its name: the rules that go by it, its address in the
/// dashboard, and the check that no other device of the project has it.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_without_a_name_goes_by_its_hostname_everywhere() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let label = json!({ "name": "Core", "color": "#3498db" });
    let label = created(&server, "label", label).await?;
    let rule = json!({
        "name": "Core switches",
        "networkDeviceNamePattern": "core-*",
        "labelsToAdd": [label],
    });
    created(&server, "network-device-label-rule", rule).await?;

    let hostname = "core-sw-07.example.com";
    let out = server
        .cli(&["network-device", "create", "--hostname", hostname, "-q"])
        .await;
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (CliExitCode::Success, "")
    );
    let path = format!("/api/network-device/{}/get-item", out.stdout.trim());
    let select = json!({ "select": { "name": true, "slug": true, "labels": { "name": true } } });
    let (_, device) = server
        .ask(Method::POST, &path, API_KEY, Some(select))
        .await?;
    assert_eq!(device["name"], hostname);
    let slug = device["slug"].as_str().unwrap_or_default();
    assert!(slug.starts_with("core-sw-07"), "{slug}");
    assert_eq!(device["labels"][0]["name"], "Core", "{device}");

    for (sent, status, answered) in [
        (
            json!({ "hostname": hostname }),
            400,
            "Network Device with the same name already exists.",
        ),
        (
            json!({ "hostname": hostname, "name": " Core switch " }),
            200,
            "Core switch",
        ),
        (
            json!({ "name": "" }),
            400,
            "hostname is required. Fill in Hostname, then try again.",
        ),
        (
            json!({ "name": "Core" }),
            400,
            "hostname is required. Fill in Hostname, then try again.",
        ),
    ] {
        let answer = create(&server, "network-device", sent.clone()).await?;
        let words = if status == 200 { "name" } else { "error" };
        assert_eq!(
            (answer.0, &answer.1[words]),
            (status, &json!(answered)),
            "{sent}"
        );
    }
    Ok(())
}
