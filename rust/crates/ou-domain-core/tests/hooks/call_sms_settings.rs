//! A project's own SMS and call providers (#17200), as the Dashboard, the API and Terraform save
//! them: what a provider can never send with is refused in the words of the Dashboard's own
//! check, and a change leaves what it says.

use crate::api::{id_of, message_of, ok, Api, Res};
use async_trait::async_trait;
use axum::http::StatusCode;
use ou_domain_core::cloud_connections::register_connection_and_credential_hooks_with_webhooks;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::{DnsLookup, SandboxError, WebhookAddresses};
use ou_testkit::or_skip;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Res<()>;

const PATH: &str = "call-sms-config";
const TABLE: &str = "ProjectCallSMSConfig";
const PRIVATE_HINT: &str = " Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";

/// Deterministic test DNS: public fixture domains resolve to a public IP, while corporate/GKE/loopback
/// test domains resolve to private or forbidden addresses without touching external DNS.
#[derive(Debug)]
struct Names;

#[async_trait]
impl DnsLookup for Names {
    async fn lookup(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        let lower = host.trim_end_matches('.').to_ascii_lowercase();
        match lower.as_str() {
            "private.corp.example" => Ok(vec![IpAddr::from([10, 20, 30, 40])]),
            "gke.corp.example" => Ok(vec![IpAddr::from([34, 118, 237, 221])]),
            "loopback.corp.example" => Ok(vec![IpAddr::from([127, 0, 0, 1])]),
            "oneuptime-nginx" => Ok(vec![IpAddr::from([34, 118, 237, 221])]),
            h if h.ends_with(".example.com") || h.ends_with(".communication.azure.com") => {
                Ok(vec![IpAddr::from([93, 184, 216, 34])])
            }
            _ => Err(SandboxError::HttpError("no such host".to_string())),
        }
    }
}

/// What the server says of each provider, and what the Dashboard's code says of many settings
/// (`RustCallAndSmsProviderSettingsGuard.test.ts` writes them, and holds the Dashboard's
/// providers to the server's). A refusal is by the use it is for.
#[derive(Deserialize)]
struct Expected {
    providers: Vec<Provider>,
    settings: Vec<Settings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Provider {
    provider_type: String,
    default_use: String,
    refusals: BTreeMap<String, Option<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    provider_type: String,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
    refusals: BTreeMap<String, Option<String>>,
}

fn expected() -> Res<Expected> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/call_sms_provider_settings.json"
    ))?)
}

async fn started_with(policy: SsrfPolicy) -> Res<Option<Api>> {
    let webhooks = WebhookAddresses::new(policy).with_dns(Arc::new(Names));
    Api::start(move |registry| {
        register_connection_and_credential_hooks_with_webhooks(registry, webhooks)
    })
    .await
}

async fn started() -> Res<Option<Api>> {
    started_with(SsrfPolicy::default()).await
}

/// The answer is a success, or this refusal.
fn judge((status, body): (StatusCode, Value), refusal: Option<&String>, about: &str) {
    match refusal {
        None => assert_eq!(status, StatusCode::OK, "{about}: {body}"),
        Some(sentence) => {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{about}: {body}");
            assert_eq!(&message_of(&body), sentence, "{about}");
        }
    }
}

/// Credentials as the form sends them: JSON text.
fn as_text(secrets: &Map<String, Value>) -> String {
    Value::Object(secrets.clone()).to_string()
}

/// The provider's settings that lack nothing: the first of its settings in the table.
fn complete<'a>(expected: &'a Expected, provider: &str) -> Res<&'a Settings> {
    expected
        .settings
        .iter()
        .find(|settings| settings.provider_type == provider)
        .ok_or_else(|| format!("no settings of {provider}").into())
}

#[tokio::test]
async fn settings_a_provider_can_never_send_with_are_refused_with_what_is_missing() -> TestResult {
    let api = or_skip!(started().await?);
    let settings = expected()?.settings;
    let mut refused = BTreeSet::new();
    for (number, case) in settings.iter().enumerate() {
        for (used_for, refusal) in &case.refusals {
            let answer = api
                .create(
                    PATH,
                    json!({
                        "name": format!("Provider {number} for {used_for}"),
                        "providerType": case.provider_type,
                        "usedFor": used_for,
                        "isProjectDefault": false,
                        "providerConfig": case.config,
                        "providerSecrets": as_text(&case.secrets),
                    }),
                )
                .await?;
            let about = format!("{} for {used_for}: {:?}", case.provider_type, case.config);
            judge(answer, refusal.as_ref(), &about);
            refused.extend(refusal.iter().map(|_| case.provider_type.as_str()));
        }
    }
    assert_eq!(
        refused.len(),
        12,
        "each provider lacks something once: {refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_change_that_takes_away_what_a_provider_needs_is_refused_and_changes_nothing(
) -> TestResult {
    let api = or_skip!(started().await?);
    let expected = expected()?;
    for provider in expected
        .providers
        .iter()
        .filter(|p| p.provider_type != "Twilio")
    {
        let name = &provider.provider_type;
        let whole = complete(&expected, name)?;
        let cases: Vec<&Settings> = expected
            .settings
            .iter()
            .filter(|settings| &settings.provider_type == name)
            .collect();
        let secret_names: BTreeSet<&String> = cases.iter().flat_map(|c| c.secrets.keys()).collect();
        for used_for in whole.refusals.keys() {
            let created = ok(api
                .create(
                    PATH,
                    json!({
                        "name": format!("{name} for {used_for}"),
                        "providerType": name,
                        "usedFor": used_for,
                        "providerConfig": whole.config,
                        "providerSecrets": as_text(&whole.secrets),
                    }),
                )
                .await?);
            let id = id_of(&created);
            for case in &cases {
                let before = api.saved(TABLE, &id).await?;
                // A credential the case lacks is taken out: one left out, or left empty, stays.
                let secrets: Map<String, Value> = secret_names
                    .iter()
                    .map(|name| {
                        let sent = case.secrets.get(*name).filter(|value| {
                            value.as_str().is_none_or(|text| !text.trim().is_empty())
                        });
                        ((*name).clone(), sent.cloned().unwrap_or(Value::Null))
                    })
                    .collect();
                let answer = api
                    .update(
                        PATH,
                        &id,
                        json!({ "providerConfig": case.config, "providerSecrets": as_text(&secrets) }),
                    )
                    .await?;
                let refusal = case.refusals.get(used_for).and_then(Option::as_ref);
                let about = format!("{name} for {used_for}: {:?}", case.config);
                judge(answer, refusal, &about);
                let after = api.saved(TABLE, &id).await?;
                if refusal.is_some() {
                    assert_eq!(after, before, "{about}");
                } else {
                    assert_eq!(after["providerConfig"], json!(case.config), "{about}");
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_provider_is_used_for_what_it_can_do_when_nothing_is_said() -> TestResult {
    let api = or_skip!(started().await?);
    let expected = expected()?;
    for provider in &expected.providers {
        let name = &provider.provider_type;
        let mut settings = json!({ "name": name, "providerType": name, "isProjectDefault": false });
        if name == "Twilio" {
            settings["twilioAccountSID"] = json!("AC00000000000000000000000000000000");
            settings["twilioAuthToken"] = json!("token");
            settings["twilioPrimaryPhoneNumber"] = json!("+14155550100");
            settings["twilioSmsPhoneNumbers"] = json!("+14155550101");
        } else {
            let whole = complete(&expected, name)?;
            settings["providerConfig"] = json!(whole.config);
            settings["providerSecrets"] = json!(as_text(&whole.secrets));
        }
        let created = ok(api.create(PATH, settings.clone()).await?);
        let id = id_of(&created);
        let saved = api.saved(TABLE, &id).await?;
        assert_eq!(saved["usedFor"], json!(provider.default_use), "{name}");

        for (used_for, refusal) in &provider.refusals {
            settings["name"] = json!(format!("{name} for {used_for}"));
            settings["usedFor"] = json!(used_for);
            let about = format!("{name} for {used_for}");
            judge(
                api.create(PATH, settings.clone()).await?,
                refusal.as_ref(),
                &about,
            );
            let change = json!({ "usedFor": used_for });
            judge(
                api.update(PATH, &id, change).await?,
                refusal.as_ref(),
                &about,
            );
        }
    }

    // Settings that make calls and send SMS cannot become a pager's as they are.
    let gateway = json!({ "name": "Ours", "providerType": "Gateway", "providerConfig": { "url": "https://gateway.example.com" } });
    let id = id_of(&ok(api.create(PATH, gateway).await?));
    api.refuses_updates(PATH, &id, &[
        (
            json!({ "providerType": "SMPP" }),
            "SMPP supports SMS only and cannot be configured for \"Calls and SMS\".",
        ),
        (
            json!({ "providerType": "Pigeon" }),
            "Provider Type must be one of \"Twilio\", \"AWS End User Messaging\", \"Amazon SNS\", \"Telnyx\", \"Vonage\", \"Plivo\", \"Azure Communication Services\", \"Sinch\", \"Gateway\", \"HTTP Template\", \"SMPP\", \"SNPP\", \"SIP Voice Gateway\", not \"Pigeon\".",
        ),
        (
            json!({ "usedFor": "Pages" }),
            "Used For must be \"Calls and SMS\", \"SMS only\" or \"Calls only\", not \"Pages\".",
        ),
    ])
    .await
}

#[tokio::test]
async fn a_projects_first_pager_leaves_its_calls_on_the_servers_own_account() -> TestResult {
    let api = or_skip!(started().await?);
    let created = ok(api
        .create(
            PATH,
            json!({
                "name": "Pager",
                "providerType": "SNPP",
                "providerConfig": { "host": "pager.example.com" },
            }),
        )
        .await?);
    let saved = api.saved(TABLE, &id_of(&created)).await?;
    assert_eq!(saved["usedFor"], "SMS only");
    assert_eq!(saved["isProjectDefaultForSms"], true);
    // No settings of the project's take its calls, so the server's own account does.
    assert_eq!(saved["isProjectDefaultForCalls"], false);
    Ok(())
}

#[tokio::test]
async fn a_field_left_out_is_gone_and_a_credential_left_out_stays() -> TestResult {
    let api = or_skip!(started().await?);
    let created = ok(api
        .create(
            PATH,
            json!({
                "name": "Carrier",
                "providerType": "SMPP",
                "providerConfig": {
                    "host": "smsc.example.com",
                    "port": 2776,
                    "systemId": "oneuptime",
                    "bindMode": "transmitter",
                    "sourceAddr": "OneUptime",
                },
                "providerSecrets": r#"{"password":"first","customCaPem":"certificate","note":" "}"#,
            }),
        )
        .await?);
    assert!(created.get("providerSecrets").is_none(), "{created}");
    let id = id_of(&created);
    let secrets = || async {
        let saved = api.saved(TABLE, &id).await?;
        let text = saved["providerSecrets"].as_str().unwrap_or("{}");
        Res::Ok(serde_json::from_str::<Value>(text)?)
    };
    assert_eq!(
        secrets().await?,
        json!({ "password": "first", "customCaPem": "certificate" })
    );

    // As the form sends them: without the fields that were emptied.
    let emptied = json!({ "host": "smsc.example.com", "port": 2776, "systemId": "oneuptime" });
    ok(api
        .update(PATH, &id, json!({ "providerConfig": emptied }))
        .await?);
    let saved = api.saved(TABLE, &id).await?;
    assert_eq!(saved["providerConfig"], emptied);
    assert_eq!(
        secrets().await?,
        json!({ "password": "first", "customCaPem": "certificate" })
    );

    ok(api
        .update(
            PATH,
            &id,
            json!({ "providerSecrets": r#"{"password":"","customCaPem":"newer"}"# }),
        )
        .await?);
    assert_eq!(
        secrets().await?,
        json!({ "password": "first", "customCaPem": "newer" })
    );
    ok(api
        .update(
            PATH,
            &id,
            json!({ "providerSecrets": r#"{"customCaPem":null}"# }),
        )
        .await?);
    assert_eq!(secrets().await?, json!({ "password": "first" }));
    api.refuses_updates(
        PATH,
        &id,
        &[
            (
                json!({ "providerSecrets": r#"{"password":null}"# }),
                "SMPP: Password is required.",
            ),
            (
                json!({ "providerSecrets": null }),
                "SMPP: Password is required.",
            ),
        ],
    )
    .await?;

    // A gateway's requests are signed: one saved without a secret gets one, and keeps it.
    let gateway = ok(api
        .create(
            PATH,
            json!({
                "name": "Gateway",
                "providerType": "Gateway",
                "providerConfig": { "url": "https://gateway.example.com" },
            }),
        )
        .await?);
    let gateway = id_of(&gateway);
    let first = api.saved(TABLE, &gateway).await?["providerSecrets"].clone();
    let secret: Value = serde_json::from_str(first.as_str().unwrap_or("{}"))?;
    assert_eq!(secret["secret"].as_str().map(str::len), Some(64));
    let moved = json!({ "providerConfig": { "url": "https://sms.example.com" } });
    ok(api.update(PATH, &gateway, moved).await?);
    assert_eq!(api.saved(TABLE, &gateway).await?["providerSecrets"], first);
    Ok(())
}

/// Every address that a provider's settings can name, each beside settings that lack nothing.
#[tokio::test]
async fn a_provider_on_the_server_itself_is_refused() -> TestResult {
    let api = or_skip!(started().await?);
    let expected = expected()?;
    for (provider, field, label) in [
        ("Gateway", "url", "Webhook URL"),
        ("HTTP Template", "url", "Webhook URL"),
        ("HTTP Template", "callUrl", "Webhook URL"),
        ("HTTP Template", "tokenUrl", "Webhook URL"),
        ("SIP Voice Gateway", "gatewayUrl", "Webhook URL"),
        ("Azure Communication Services", "endpoint", "Webhook URL"),
        (
            "Azure Communication Services",
            "cognitiveServicesEndpoint",
            "Webhook URL",
        ),
        ("SMPP", "host", "SMPP server"),
        ("SNPP", "host", "SNPP server"),
    ] {
        let refusal = format!(
            "{label} points to a private, loopback, or link-local address and is not allowed."
        );
        let settings = complete(&expected, provider)?;
        for host in [
            "127.0.0.1",
            "169.254.169.254",
            "[::1]",
            "metadata.google.internal",
        ] {
            let mut config = settings.config.clone();
            let address = match field {
                "host" => host.trim_matches(['[', ']']).to_owned(),
                _ => format!("http://{host}/messages"),
            };
            config.insert(field.to_owned(), json!(address));
            let answer = api
                .create(
                    PATH,
                    json!({
                        "name": format!("{provider} at {address}"),
                        "providerType": provider,
                        "providerConfig": config,
                        "providerSecrets": as_text(&settings.secrets),
                    }),
                )
                .await?;
            judge(
                answer,
                Some(&refusal),
                &format!("{provider}'s {field}: {address}"),
            );
        }
    }
    Ok(())
}

/// Save-time SSRF, async DNS, and unsafe TCP host validation on `ProjectCallSMSConfig` create
/// and update, matching Node's `ProjectCallSMSConfigService` / `SSRFProtection`.
#[tokio::test]
async fn project_call_sms_ssrf_dns_and_unsafe_tcp_hosts_are_enforced() -> TestResult {
    let api = or_skip!(started().await?);

    // 1. Strict policy (default / ALLOW_PRIVATE_NETWORK_WEBHOOKS=false) refuses private IPs,
    //    GKE service range, cluster-internal hostnames, single-label K8s service names, and
    //    DNS targets resolving to private/GKE/loopback addresses or failing DNS.
    let smpp_private = format!(
        "SMPP server points to a private network address and is not allowed.{PRIVATE_HINT}"
    );
    let snpp_private = format!(
        "SNPP server points to a private network address and is not allowed.{PRIVATE_HINT}"
    );
    let smpp_dns_private = format!(
        "SMPP server resolves to a private network address and is not allowed.{PRIVATE_HINT}"
    );
    let smpp_dns_forbidden =
        "SMPP server resolves to a private, loopback, or link-local address and is not allowed."
            .to_string();
    let smpp_dns_missing = "SMPP server hostname could not be resolved via DNS.".to_string();

    for (host, port, expected_err) in [
        ("10.123.4.19", 5432, &smpp_private),
        ("34.118.224.1", 443, &smpp_private),
        ("34.118.236.65", 4721, &smpp_private),
        ("kubernetes.default.svc", 443, &smpp_private),
        ("oneuptime-nginx", 2775, &smpp_private),
        ("private.corp.example", 2775, &smpp_dns_private),
        ("gke.corp.example", 2775, &smpp_dns_private),
        ("loopback.corp.example", 2775, &smpp_dns_forbidden),
        ("nonexistent.invalid", 2775, &smpp_dns_missing),
    ] {
        let answer = api
            .create(
                PATH,
                json!({
                    "name": format!("SMPP {host}"),
                    "providerType": "SMPP",
                    "providerConfig": { "host": host, "port": port, "systemId": "probe" },
                    "providerSecrets": r#"{"password":"secret"}"#,
                }),
            )
            .await?;
        judge(answer, Some(expected_err), &format!("SMPP create {host}"));
    }

    for (host, port) in [
        ("10.123.0.1", 10250),
        ("34.118.224.1", 443),
        ("kubernetes.default.svc", 443),
        ("oneuptime-nginx", 444),
    ] {
        let answer = api
            .create(
                PATH,
                json!({
                    "name": format!("SNPP {host}"),
                    "providerType": "SNPP",
                    "providerConfig": { "host": host, "port": port, "loginId": "probe" },
                    "providerSecrets": "{}",
                }),
            )
            .await?;
        judge(answer, Some(&snpp_private), &format!("SNPP create {host}"));
    }

    let webhook_private = format!(
        "Webhook URL points to a private network address and is not allowed.{PRIVATE_HINT}"
    );
    let webhook_dns_private = format!(
        "Webhook URL resolves to a private network address and is not allowed.{PRIVATE_HINT}"
    );
    for (url, expected_err) in [
        ("http://oneuptime-nginx/", &webhook_private),
        ("http://kubernetes.default.svc/", &webhook_private),
        ("http://34.118.224.1/", &webhook_private),
        ("http://10.0.0.5/", &webhook_private),
        ("https://gke.corp.example/sms", &webhook_dns_private),
        ("https://private.corp.example/sms", &webhook_dns_private),
    ] {
        let answer = api
            .create(
                PATH,
                json!({
                    "name": format!("HTTP {url}"),
                    "providerType": "HTTP Template",
                    "providerConfig": { "url": url, "method": "GET", "preset": "custom" },
                    "providerSecrets": "{}",
                }),
            )
            .await?;
        judge(answer, Some(expected_err), &format!("HTTP Template {url}"));
    }

    // 2. SMPP and SNPP refuse hosts with [\s/?#@\\] characters on both create and update.
    let created_smpp = ok(api
        .create(
            PATH,
            json!({
                "name": "Valid SMPP",
                "providerType": "SMPP",
                "providerConfig": { "host": "smsc.example.com", "port": 2775, "systemId": "oneuptime" },
                "providerSecrets": r#"{"password":"secret"}"#,
            }),
        )
        .await?);
    let smpp_id = id_of(&created_smpp);
    let created_snpp = ok(api
        .create(
            PATH,
            json!({
                "name": "Valid SNPP",
                "providerType": "SNPP",
                "providerConfig": { "host": "pager.example.com", "port": 444 },
                "providerSecrets": "{}",
            }),
        )
        .await?);
    let snpp_id = id_of(&created_snpp);
    let invalid_host = "Server host is not valid.".to_string();

    for bad_host in [
        "127.0.0.1@smsc.example.com",
        "smsc.example.com#x",
        "smsc.example.com/path",
        "smsc.example.com?q=1",
        "smsc.example.com\\x",
        "smsc example.com",
        "smsc\texample.com",
        "smsc\nexample.com",
        "[]",
    ] {
        let smpp_create = api
            .create(
                PATH,
                json!({
                    "name": "Bad SMPP",
                    "providerType": "SMPP",
                    "providerConfig": { "host": bad_host, "port": 2775, "systemId": "oneuptime" },
                    "providerSecrets": r#"{"password":"secret"}"#,
                }),
            )
            .await?;
        judge(
            smpp_create,
            Some(&invalid_host),
            &format!("SMPP create {bad_host:?}"),
        );

        let smpp_update = api
            .update(
                PATH,
                &smpp_id,
                json!({
                    "providerConfig": { "host": bad_host, "port": 2775, "systemId": "oneuptime" },
                    "providerSecrets": r#"{"password":"secret"}"#,
                }),
            )
            .await?;
        judge(
            smpp_update,
            Some(&invalid_host),
            &format!("SMPP update {bad_host:?}"),
        );

        let snpp_create = api
            .create(
                PATH,
                json!({
                    "name": "Bad SNPP",
                    "providerType": "SNPP",
                    "providerConfig": { "host": bad_host, "port": 444 },
                    "providerSecrets": "{}",
                }),
            )
            .await?;
        judge(
            snpp_create,
            Some(&invalid_host),
            &format!("SNPP create {bad_host:?}"),
        );

        let snpp_update = api
            .update(
                PATH,
                &snpp_id,
                json!({
                    "providerConfig": { "host": bad_host, "port": 444 },
                }),
            )
            .await?;
        judge(
            snpp_update,
            Some(&invalid_host),
            &format!("SNPP update {bad_host:?}"),
        );
    }

    // Update to a private/DNS-rebound target is also refused under strict policy.
    let update_private = api
        .update(
            PATH,
            &smpp_id,
            json!({
                "providerConfig": { "host": "private.corp.example", "port": 2775, "systemId": "oneuptime" },
                "providerSecrets": r#"{"password":"secret"}"#,
            }),
        )
        .await?;
    judge(
        update_private,
        Some(&smpp_dns_private),
        "SMPP update private DNS",
    );

    // 3. Opaque errors (BILLING_ENABLED=true): private DNS, loopback DNS, and missing DNS all
    //    produce the same opaque refusal so internal hostnames cannot be enumerated.
    let billed = or_skip!(
        started_with(SsrfPolicy {
            allow_private_networks: false,
            opaque_errors: true,
            ..SsrfPolicy::default()
        })
        .await?
    );
    let opaque_smpp = "SMPP server could not be reached.".to_string();
    for host in [
        "private.corp.example",
        "gke.corp.example",
        "loopback.corp.example",
        "nonexistent.invalid",
    ] {
        let answer = billed
            .create(
                PATH,
                json!({
                    "name": format!("Billed {host}"),
                    "providerType": "SMPP",
                    "providerConfig": { "host": host, "port": 2775, "systemId": "oneuptime" },
                    "providerSecrets": r#"{"password":"secret"}"#,
                }),
            )
            .await?;
        judge(answer, Some(&opaque_smpp), &format!("billed {host}"));
    }

    // 4. Self-hosted with ALLOW_PRIVATE_NETWORK_WEBHOOKS=true allows private IPs/hosts while
    //    still refusing forbidden loopback/metadata targets and unsafe host characters.
    let open = or_skip!(
        started_with(SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("allowlisted.internal")
                .into_iter()
                .collect(),
            ..SsrfPolicy::default()
        })
        .await?
    );
    ok(open
        .create(
            PATH,
            json!({
                "name": "Private SMPP IP",
                "providerType": "SMPP",
                "providerConfig": { "host": "10.0.0.5", "port": 2775, "systemId": "oneuptime" },
                "providerSecrets": r#"{"password":"secret"}"#,
            }),
        )
        .await?);
    ok(open
        .create(
            PATH,
            json!({
                "name": "Private SNPP DNS",
                "providerType": "SNPP",
                "providerConfig": { "host": "private.corp.example", "port": 444 },
                "providerSecrets": "{}",
            }),
        )
        .await?);
    ok(open
        .create(
            PATH,
            json!({
                "name": "Allowlisted SNPP",
                "providerType": "SNPP",
                "providerConfig": { "host": "allowlisted.internal", "port": 444 },
                "providerSecrets": "{}",
            }),
        )
        .await?);
    let open_loopback = open
        .create(
            PATH,
            json!({
                "name": "Open Loopback DNS",
                "providerType": "SMPP",
                "providerConfig": { "host": "loopback.corp.example", "port": 2775, "systemId": "oneuptime" },
                "providerSecrets": r#"{"password":"secret"}"#,
            }),
        )
        .await?;
    judge(
        open_loopback,
        Some(&smpp_dns_forbidden),
        "open loopback DNS",
    );
    let open_unsafe = open
        .create(
            PATH,
            json!({
                "name": "Open Unsafe Host",
                "providerType": "SMPP",
                "providerConfig": { "host": "127.0.0.1@private.corp.example", "port": 2775, "systemId": "oneuptime" },
                "providerSecrets": r#"{"password":"secret"}"#,
            }),
        )
        .await?;
    judge(open_unsafe, Some(&invalid_host), "open unsafe host");
    Ok(())
}

/// A policy of the project whose calls come in on a number of this provider.
async fn policy_with_a_number(api: &Api, provider: Uuid) -> Res<Uuid> {
    let policy: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncomingCallPolicy"
             ("projectId", "name", "slug", "projectCallSMSConfigId", "routingPhoneNumber",
              "callProviderPhoneNumberId", "version")
           VALUES ($1, 'Support', 'support', $2, '+14155550101', 'PN1', 1)
           RETURNING "_id""#,
    )
    .bind(api.project)
    .bind(provider)
    .fetch_one(&api.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyPhoneNumber"
             ("projectId", "incomingCallPolicyId", "projectCallSMSConfigId", "phoneNumber",
              "callProviderPhoneNumberId", "version")
           VALUES ($1, $2, $3, '+14155550101', 'PN1', 1)"#,
    )
    .bind(api.project)
    .bind(policy)
    .bind(provider)
    .execute(&api.pool)
    .await?;
    Ok(policy)
}

/// How many numbers a policy has, and what it says itself: the first one's id, and the provider.
async fn numbers_of(api: &Api, policy: Uuid) -> Res<(i64, Option<String>, Option<Uuid>)> {
    Ok(sqlx::query_as(
        r#"SELECT (SELECT COUNT(*) FROM "IncomingCallPolicyPhoneNumber"
                   WHERE "incomingCallPolicyId" = policy."_id"),
                  policy."callProviderPhoneNumberId", policy."projectCallSMSConfigId"
           FROM "IncomingCallPolicy" AS policy WHERE policy."_id" = $1"#,
    )
    .bind(policy)
    .fetch_one(&api.pool)
    .await?)
}

#[tokio::test]
async fn a_provider_whose_number_cannot_be_given_back_is_not_deleted() -> TestResult {
    let api = or_skip!(started().await?);
    // Without its token nobody can ask Twilio to take the number back.
    let provider: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ProjectCallSMSConfig"
             ("projectId", "name", "slug", "twilioAccountSID", "twilioPrimaryPhoneNumber",
              "version")
           VALUES ($1, 'Twilio', 'twilio', 'AC1', '+14155550100', 1)
           RETURNING "_id""#,
    )
    .bind(api.project)
    .fetch_one(&api.pool)
    .await?;
    let policy = policy_with_a_number(&api, provider).await?;

    let (status, refused) = api.delete(PATH, &provider.to_string()).await?;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    assert_eq!(
        message_of(&refused),
        "Notification service could not release the incoming-call phone number (HTTP 400)."
    );
    api.saved(TABLE, &provider.to_string()).await?;
    assert_eq!(
        numbers_of(&api, policy).await?,
        (1, Some("PN1".to_string()), Some(provider))
    );
    Ok(())
}

#[tokio::test]
async fn a_provider_that_goes_takes_its_numbers_out_of_their_policies() -> TestResult {
    let api = or_skip!(started().await?);
    // The numbers of a phone system in the house are nobody's to give back.
    let created = ok(api
        .create(
            PATH,
            json!({
                "name": "Phone system",
                "providerType": "SIP Voice Gateway",
                "providerConfig": { "gatewayUrl": "https://sip.example.com:8443" },
                "providerSecrets": r#"{"gatewaySecret":"gateway-secret"}"#,
            }),
        )
        .await?);
    let policy = policy_with_a_number(&api, Uuid::parse_str(&id_of(&created))?).await?;

    ok(api.delete(PATH, &id_of(&created)).await?);

    assert!(api.saved(TABLE, &id_of(&created)).await.is_err());
    assert_eq!(numbers_of(&api, policy).await?, (0, None, None));
    Ok(())
}

#[tokio::test]
async fn aws_and_azure_configs_auto_generate_and_keep_delivery_report_secrets() -> TestResult {
    let api = or_skip!(started().await?);

    // 1. AWS End User Messaging created without webhookVerifyToken gets a 64-char hex secret.
    let aws = ok(api
        .create(
            PATH,
            json!({
                "name": "AWS SMS",
                "providerType": "AWS End User Messaging",
                "usedFor": "SMS only",
                "providerConfig": {
                    "region": "us-east-1",
                    "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
                    "originationIdentity": "+14155550100",
                },
                "providerSecrets": r#"{"secretAccessKey":"aws-secret"}"#,
            }),
        )
        .await?);
    let aws_id = id_of(&aws);
    let aws_saved = api.saved(TABLE, &aws_id).await?;
    let aws_secrets: Value =
        serde_json::from_str(aws_saved["providerSecrets"].as_str().unwrap_or("{}"))?;
    let aws_token = aws_secrets["webhookVerifyToken"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(aws_token.len(), 64, "{aws_secrets}");

    // Updating unrelated settings preserves the auto-generated webhookVerifyToken.
    ok(api
        .update(
            PATH,
            &aws_id,
            json!({
                "providerConfig": {
                    "region": "us-west-2",
                    "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
                    "originationIdentity": "+14155550100",
                }
            }),
        )
        .await?);
    let aws_after = api.saved(TABLE, &aws_id).await?;
    let aws_secrets_after: Value =
        serde_json::from_str(aws_after["providerSecrets"].as_str().unwrap_or("{}"))?;
    assert_eq!(aws_secrets_after["webhookVerifyToken"], aws_token);

    // 2. Azure Communication Services created without webhookSecret gets a 64-char hex secret,
    //    and moving its endpoint does not demand re-entering the inbound webhookSecret (#21683).
    let azure = ok(api
        .create(
            PATH,
            json!({
                "name": "Azure SMS",
                "providerType": "Azure Communication Services",
                "usedFor": "SMS only",
                "providerConfig": {
                    "endpoint": "https://first.communication.azure.com",
                    "fromNumber": "+14155550100",
                },
                "providerSecrets": r#"{"accessKey":"azure-key"}"#,
            }),
        )
        .await?);
    let azure_id = id_of(&azure);
    let azure_saved = api.saved(TABLE, &azure_id).await?;
    let azure_secrets: Value =
        serde_json::from_str(azure_saved["providerSecrets"].as_str().unwrap_or("{}"))?;
    let azure_token = azure_secrets["webhookSecret"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(azure_token.len(), 64, "{azure_secrets}");

    ok(api
        .update(
            PATH,
            &azure_id,
            json!({
                "providerConfig": {
                    "endpoint": "https://second.communication.azure.com",
                    "fromNumber": "+14155550100",
                },
                "providerSecrets": r#"{"accessKey":"azure-key-2"}"#,
            }),
        )
        .await?);
    let azure_after = api.saved(TABLE, &azure_id).await?;
    let azure_secrets_after: Value =
        serde_json::from_str(azure_after["providerSecrets"].as_str().unwrap_or("{}"))?;
    assert_eq!(azure_secrets_after["webhookSecret"], azure_token);
    Ok(())
}
