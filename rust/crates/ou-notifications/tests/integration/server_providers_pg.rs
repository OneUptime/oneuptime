//! What the installation itself sends SMS and places calls through, as the admin dashboard saves it
//! and its environment sets it, for each of the two on its own (#17193, #17416, #17458). The app
//! and the workers read it each in their own way.

use std::path::Path;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_config::{EnvSource, DEFAULT_ENCRYPTION_SECRET};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::telephony_config::ServerTelephonyConfig;
use ou_notifications::voice_sms::{OutgoingMessage, Sender};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::support::{Answer, FakeServer, TestResult};
use crate::telephony_support::{dispatcher_asking, PUBLIC_URL};

const TO: &str = "+15552223333";
const OLD_GATEWAY: &str = "https://gateway.example.com/hook";

/// What an admin saved for the SMS, or for the calls: the provider, its settings and its secrets.
type Saved = (Option<&'static str>, Value, Value);

/// The columns of `sms` and `calls`.
fn columns(sms: Saved, calls: Saved) -> Value {
    json!({
        "smsProvider": sms.0, "smsProviderConfig": sms.1, "smsProviderSecrets": sms.2,
        "callProvider": calls.0, "callProviderConfig": calls.1, "callProviderSecrets": calls.2,
    })
}

/// The settings as the app reads them, and as the workers do.
async fn read_both_ways(
    pool: &PgPool,
    environment: &[(&str, &str)],
) -> Result<[ServerTelephonyConfig; 2], Box<dyn std::error::Error>> {
    let environment = EnvSource::from_pairs(environment.iter().copied());
    let config = PgServiceConfig {
        encryption_secret: environment.encryption_secret_or_default(),
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
    Ok([
        ServerTelephonyConfig::read_through(&service, &environment).await?,
        ServerTelephonyConfig::read(pool, &environment).await?,
    ])
}

/// The account an SMS or a call goes out on: what its provider is signed in to with, or why there
/// is none.
async fn account_of(
    settings: &ServerTelephonyConfig,
    is_call: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let provider = match settings.sender(TO, is_call, None) {
        Ok(Sender::Other(provider)) => provider,
        Ok(Sender::Twilio(_)) => return Ok("Twilio".to_owned()),
        Err(why) => return Ok(why),
    };
    let server = FakeServer::start(vec![Answer::json(200, &json!({ "id": "message-1" }))]).await?;
    let message = provider.for_message(OutgoingMessage {
        is_call,
        public_url: PUBLIC_URL,
        log: Some(("log-1".to_owned(), "token-1")),
        ..OutgoingMessage::default()
    });
    dispatcher_asking(&server.base)?
        .dispatch(&message, TO, "Disk full", is_call)
        .await?;
    Ok(server.request(0)?.header("authorization").to_owned())
}

#[tokio::test]
async fn each_channel_uses_what_was_saved_for_its_provider() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let telnyx = json!({ "fromNumber": "+15550001111", "texmlApplicationId": "app-1" });
    let telnyx_key = json!({ "apiKey": "key-1" });
    let plivo = json!({ "authId": "MA1", "fromNumber": "+15550002222" });
    let plivo_key = json!({ "authToken": "token-1" });
    let as_telnyx = "Bearer key-1".to_owned();
    let as_plivo = format!("Basic {}", STANDARD.encode("MA1:token-1"));
    let telnyx_alone = json!({ "Telnyx": telnyx });
    let telnyx_key_alone = json!({ "Telnyx": telnyx_key });

    for (name, sms, calls, expected) in [
        (
            "a provider for each, with what was typed for another one before",
            (
                Some("Telnyx"),
                json!({ "Telnyx": telnyx, "Plivo": { "authId": "MA0" } }),
                json!({ "Telnyx": telnyx_key, "Plivo": { "authToken": "token-0" } }),
            ),
            (
                Some("Plivo"),
                json!({ "Telnyx": { "fromNumber": "+15550009999" }, "Plivo": plivo }),
                json!({ "Telnyx": { "apiKey": "key-0" }, "Plivo": plivo_key }),
            ),
            [as_telnyx.clone(), as_plivo.clone()],
        ),
        (
            "one for both, typed for the SMS",
            (
                Some("Telnyx"),
                telnyx_alone.clone(),
                telnyx_key_alone.clone(),
            ),
            (Some("Telnyx"), Value::Null, Value::Null),
            [as_telnyx.clone(), as_telnyx.clone()],
        ),
        (
            "one for both, typed for the calls",
            (
                Some("Telnyx"),
                json!({ "Plivo": plivo }),
                json!({ "Plivo": plivo_key }),
            ),
            (Some("Telnyx"), telnyx_alone, telnyx_key_alone),
            [as_telnyx.clone(), as_telnyx.clone()],
        ),
        (
            "settings that name no provider",
            (Some("Telnyx"), telnyx.clone(), telnyx_key.clone()),
            (Some("Plivo"), plivo.clone(), plivo_key.clone()),
            [as_telnyx.clone(), as_plivo.clone()],
        ),
        (
            "what is saved is another provider's",
            (
                Some("Telnyx"),
                json!({ "Plivo": plivo }),
                json!({ "Plivo": plivo_key }),
            ),
            (Some("Plivo"), json!({}), json!({})),
            ["Telnyx: API Key is required.".to_owned(), as_plivo.clone()],
        ),
    ] {
        save_server_telephony(&pool, &columns(sms, calls)).await?;
        for settings in read_both_ways(&pool, &[]).await? {
            for (is_call, account) in [false, true].into_iter().zip(&expected) {
                let used = account_of(&settings, is_call).await?;
                assert_eq!(used, *account, "{name}, a call: {is_call}");
            }
        }
    }

    // What the environment names comes first, for its channel alone.
    let sms = (Some("Telnyx"), telnyx, telnyx_key);
    save_server_telephony(&pool, &columns(sms, (Some("Plivo"), plivo, plivo_key))).await?;
    let environment = [
        ("GLOBAL_SMS_PROVIDER", "Telnyx"),
        (
            "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
            r#"{"fromNumber":"+15550003333"}"#,
        ),
        (
            "GLOBAL_SMS_PROVIDER_SECRETS_JSON",
            r#"{"apiKey":"key-of-the-environment"}"#,
        ),
    ];
    for settings in read_both_ways(&pool, &environment).await? {
        let sms = account_of(&settings, false).await?;
        assert_eq!(sms, "Bearer key-of-the-environment");
        assert_eq!(account_of(&settings, true).await?, as_plivo);
    }
    Ok(())
}

/// An installation that set its gateway up before there was a provider for each channel.
#[tokio::test]
async fn a_gateway_set_up_for_both_before_is_still_used() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let nothing = (None, Value::Null, Value::Null);
    let chosen_again = (Some("Gateway"), json!({}), Value::Null);
    let spaced = format!(" {OLD_GATEWAY} ");
    let encrypted = |secret: &str| ou_crypto::encrypt(secret, DEFAULT_ENCRYPTION_SECRET);
    for channel in [nothing, chosen_again] {
        // Without the spaces around them, whether the secret is stored encrypted or not.
        for (address, stored, secret) in [
            (OLD_GATEWAY, encrypted("secret-1"), "secret-1"),
            (OLD_GATEWAY, "secret-1".to_owned(), "secret-1"),
            (spaced.as_str(), encrypted(" secret 1 "), "secret 1"),
            (spaced.as_str(), " secret 1 ".to_owned(), "secret 1"),
            (OLD_GATEWAY, String::new(), ""),
        ] {
            let mut saved = columns(channel.clone(), channel.clone());
            saved["callAndSmsProvider"] = json!("Gateway");
            saved["callAndSmsGatewayUrl"] = json!(address);
            saved["callAndSmsGatewaySecret"] = json!(stored);
            save_server_telephony(&pool, &saved).await?;
            for settings in read_both_ways(&pool, &[]).await? {
                for is_call in [false, true] {
                    let gateway = settings.gateway_config(is_call).ok_or("no gateway")?;
                    assert_eq!(gateway, (OLD_GATEWAY.to_owned(), secret.to_owned()));
                }
            }
        }
    }
    Ok(())
}

/// What an SMS to `to`, or a call, goes out through: an account and the number it sends from, or
/// a provider and where it is asked, or why nothing sends it.
fn goes_through(settings: &ServerTelephonyConfig, to: &str, is_call: bool) -> String {
    match settings.sender(to, is_call, None) {
        Ok(Sender::Twilio(twilio)) => {
            format!("{} from {}", twilio.account.account_sid, twilio.from)
        }
        Ok(Sender::Other(other)) if other.base_url.is_empty() => format!("{:?}", other.kind),
        Ok(Sender::Other(other)) => other.base_url.clone(),
        Err(why) => why,
    }
}

const NO_ACCOUNT_FOR_SMS: &str = "No Twilio account is set up to send SMS. The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Create Call and SMS can add this project's own in Project Settings > Notifications > Notification Channels.";
const NO_ACCOUNT_FOR_CALLS: &str = "No Twilio account is set up to make phone calls. The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Create Call and SMS can add this project's own in Project Settings > Notifications > Notification Channels.";

/// The server's own Twilio account, with these `numbers`.
fn twilio(numbers: Value) -> Value {
    let mut saved = json!({ "twilioAccountSID": "AC1", "twilioAuthToken": "token-1" });
    if let (Some(saved), Value::Object(numbers)) = (saved.as_object_mut(), numbers) {
        saved.extend(numbers);
    }
    saved
}

/// One installation: what is saved and what its environment sets, and what its SMS and its calls
/// go out through then.
struct Installation {
    name: &'static str,
    saved: Value,
    environment: &'static [(&'static str, &'static str)],
    sms: &'static str,
    calls: &'static str,
}

async fn check(pool: &PgPool, installations: Vec<Installation>) -> TestResult {
    for installation in installations {
        let name = installation.name;
        save_server_telephony(pool, &installation.saved).await?;
        for settings in read_both_ways(pool, installation.environment).await? {
            for (is_call, expected) in [(false, installation.sms), (true, installation.calls)] {
                let through = goes_through(&settings, TO, is_call);
                assert_eq!(through, expected, "{name}, a call: {is_call}");
                // The Admin Dashboard says that it is set up exactly when it can send.
                let problem = settings.set_up_problem(is_call);
                let can_send = settings.sender(TO, is_call, None).is_ok();
                assert_eq!(problem.is_none(), can_send, "{name}: {problem:?}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_account_sends_what_it_is_used_for_from_the_numbers_it_lists() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let installations = vec![
        Installation {
            name: "nothing saved",
            saved: json!({}),
            environment: &[],
            sms: NO_ACCOUNT_FOR_SMS,
            calls: NO_ACCOUNT_FOR_CALLS,
        },
        Installation {
            name: "for both",
            saved: twilio(json!({ "twilioPrimaryPhoneNumber": "+15550001111" })),
            environment: &[],
            sms: "AC1 from +15550001111",
            calls: "AC1 from +15550001111",
        },
        Installation {
            name: "for SMS only, which the dashboard asks no primary number for",
            saved: twilio(json!({
                "twilioUsedFor": "SMS only",
                "twilioSmsPhoneNumbers": "+447700900123;\n+15550002222",
            })),
            environment: &[],
            sms: "AC1 from +15550002222",
            calls: NO_ACCOUNT_FOR_CALLS,
        },
        Installation {
            name: "for SMS only, without a number to send them from",
            saved: twilio(json!({
                "twilioUsedFor": "SMS only",
                "twilioPrimaryPhoneNumber": "+15550001111",
            })),
            environment: &[],
            sms: NO_ACCOUNT_FOR_SMS,
            calls: NO_ACCOUNT_FOR_CALLS,
        },
        Installation {
            name: "for calls only",
            saved: twilio(json!({
                "twilioUsedFor": "Calls only",
                "twilioPrimaryPhoneNumber": "+15550001111",
            })),
            environment: &[],
            sms: NO_ACCOUNT_FOR_SMS,
            calls: "AC1 from +15550001111",
        },
        Installation {
            name: "of the environment, for SMS only",
            saved: twilio(json!({ "twilioPrimaryPhoneNumber": "+15550001111" })),
            environment: &[
                ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
                ("GLOBAL_TWILIO_AUTH_TOKEN", "token-2"),
                ("GLOBAL_TWILIO_USED_FOR", "sms-only"),
                ("GLOBAL_TWILIO_SMS_PHONE_NUMBERS", "+15550004444"),
            ],
            sms: "AC2 from +15550004444",
            calls: NO_ACCOUNT_FOR_CALLS,
        },
        Installation {
            name: "of the environment, for calls only",
            saved: json!({}),
            environment: &[
                ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
                ("GLOBAL_TWILIO_AUTH_TOKEN", "token-2"),
                ("GLOBAL_TWILIO_USED_FOR", "calls-only"),
                ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550003333"),
            ],
            sms: NO_ACCOUNT_FOR_SMS,
            calls: "AC2 from +15550003333",
        },
        Installation {
            name: "of the environment, for both",
            saved: json!({}),
            environment: &[
                ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
                ("GLOBAL_TWILIO_AUTH_TOKEN", "token-2"),
                ("GLOBAL_TWILIO_USED_FOR", "calls-and-sms"),
                ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+447700900123"),
                ("GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS", "+4915112345678; +15550005555"),
            ],
            sms: "AC2 from +15550005555",
            calls: "AC2 from +15550005555",
        },
        Installation {
            name: "of the environment, and something is wrong with it: not the saved one",
            saved: twilio(json!({ "twilioPrimaryPhoneNumber": "+15550001111" })),
            environment: &[
                ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
                ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550003333"),
            ],
            sms: "The Twilio account set by environment variables cannot send: GLOBAL_TWILIO_AUTH_TOKEN is not set: Twilio refuses the account without its auth token.",
            calls: "The Twilio account set by environment variables cannot send: GLOBAL_TWILIO_AUTH_TOKEN is not set: Twilio refuses the account without its auth token.",
        },
    ];
    check(&pool, installations).await?;

    // The number in the recipient's country, else the first; SMS from those listed for them.
    let saved = twilio(json!({
        "twilioPrimaryPhoneNumber": "+15550001111",
        "twilioSecondaryPhoneNumbers": "+447700900123\n+4915112345678",
        "twilioSmsPhoneNumbers": "+15550002222;+447700900999",
    }));
    save_server_telephony(&pool, &saved).await?;
    for settings in read_both_ways(&pool, &[]).await? {
        for (to, sms, call) in [
            ("+447911123456", "+447700900999", "+447700900123"),
            ("+4917612345678", "+15550002222", "+4915112345678"),
            ("+33612345678", "+15550002222", "+15550001111"),
        ] {
            assert_eq!(
                goes_through(&settings, to, false),
                format!("AC1 from {sms}")
            );
            assert_eq!(
                goes_through(&settings, to, true),
                format!("AC1 from {call}")
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn each_channel_goes_through_what_was_chosen_for_it() -> TestResult {
    const ACCOUNT: &str = "AC1 from +15550001111";
    const GATEWAY: &str = "https://new-gateway.example.com/hook";
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let account = || twilio(json!({ "twilioPrimaryPhoneNumber": "+15550001111" }));
    let with = |more: Value| {
        let mut saved = account();
        if let (Some(saved), Value::Object(more)) = (saved.as_object_mut(), more) {
            saved.extend(more);
        }
        saved
    };
    let telnyx_for_both = || {
        with(json!({
            "smsProvider": "Telnyx", "callProvider": "Telnyx",
            "smsProviderConfig": {
                "Telnyx": { "fromNumber": "+15550009999", "texmlApplicationId": "app-1" },
            },
            "smsProviderSecrets": { "Telnyx": { "apiKey": "key-1" } },
        }))
    };
    let installations = vec![
        Installation {
            name: "Twilio, with a gateway that was used before",
            saved: with(json!({
                "callAndSmsProvider": "Twilio",
                "callAndSmsGatewayUrl": OLD_GATEWAY, "callAndSmsGatewaySecret": "secret-1",
            })),
            environment: &[],
            sms: ACCOUNT,
            calls: ACCOUNT,
        },
        Installation {
            name: "Twilio for each, chosen after a gateway for both",
            saved: with(json!({
                "smsProvider": "Twilio", "callProvider": "Twilio",
                "callAndSmsProvider": "Gateway",
                "callAndSmsGatewayUrl": OLD_GATEWAY, "callAndSmsGatewaySecret": "secret-1",
            })),
            environment: &[],
            sms: ACCOUNT,
            calls: ACCOUNT,
        },
        Installation {
            name: "a gateway for SMS alone",
            saved: with(json!({
                "smsProvider": "Gateway", "callProvider": "Twilio",
                "smsProviderConfig": { "Gateway": { "url": GATEWAY } },
                "smsProviderSecrets": { "Gateway": { "secret": "secret-2" } },
            })),
            environment: &[],
            sms: GATEWAY,
            calls: ACCOUNT,
        },
        Installation {
            name: "a gateway without its address",
            saved: with(json!({ "smsProvider": "Gateway", "callProvider": "Gateway" })),
            environment: &[],
            sms: "No Twilio account or SMS gateway is set up under Settings > Call and SMS.",
            calls: "No Twilio account or call gateway is set up under Settings > Call and SMS.",
        },
        Installation {
            name: "a gateway for both without its address",
            saved: with(json!({
                "callAndSmsProvider": "Gateway",
                "callAndSmsGatewayUrl": "  ", "callAndSmsGatewaySecret": "secret-1",
            })),
            environment: &[],
            sms: "No Twilio account or SMS gateway is set up under Settings > Call and SMS.",
            calls: "No Twilio account or call gateway is set up under Settings > Call and SMS.",
        },
        Installation {
            name: "names that are no provider's",
            saved: with(json!({
                "smsProvider": "Pigeon", "callProvider": "Pigeon", "callAndSmsProvider": "Pigeon",
                "callAndSmsGatewayUrl": OLD_GATEWAY, "callAndSmsGatewaySecret": "secret-1",
            })),
            environment: &[],
            sms: ACCOUNT,
            calls: ACCOUNT,
        },
        Installation {
            name: "a provider whose key is missing",
            saved: with(json!({
                "smsProvider": "Telnyx",
                "smsProviderConfig": { "Telnyx": { "fromNumber": "+15550009999" } },
            })),
            environment: &[],
            sms: "Telnyx: API Key is required.",
            calls: ACCOUNT,
        },
        Installation {
            name: "the environment names a gateway for SMS",
            saved: account(),
            environment: &[
                ("GLOBAL_SMS_PROVIDER", "gateway"),
                (
                    "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
                    r#"{"url":"https://new-gateway.example.com/hook"}"#,
                ),
            ],
            sms: GATEWAY,
            calls: ACCOUNT,
        },
        Installation {
            name: "the environment names a gateway for calls",
            saved: account(),
            environment: &[
                ("GLOBAL_CALL_PROVIDER", "Gateway"),
                (
                    "GLOBAL_CALL_PROVIDER_CONFIG_JSON",
                    r#"{"url":"https://new-gateway.example.com/hook"}"#,
                ),
            ],
            sms: ACCOUNT,
            calls: GATEWAY,
        },
        Installation {
            name: "the environment names Twilio",
            saved: telnyx_for_both(),
            environment: &[
                ("GLOBAL_SMS_PROVIDER", "twilio"),
                ("GLOBAL_CALL_PROVIDER", "Twilio"),
            ],
            sms: ACCOUNT,
            calls: ACCOUNT,
        },
        Installation {
            name: "the environment names Twilio, and a gateway was used for both",
            saved: with(json!({
                "callAndSmsProvider": "Gateway",
                "callAndSmsGatewayUrl": OLD_GATEWAY, "callAndSmsGatewaySecret": "secret-1",
            })),
            environment: &[("GLOBAL_SMS_PROVIDER", "twilio")],
            sms: ACCOUNT,
            calls: OLD_GATEWAY,
        },
        Installation {
            name: "the environment names nobody OneUptime knows",
            saved: telnyx_for_both(),
            environment: &[("GLOBAL_CALL_PROVIDER", "telnix")],
            sms: "Telnyx",
            calls: r#"GLOBAL_CALL_PROVIDER is set to an unknown provider "telnix"."#,
        },
        Installation {
            name: "the environment names one that makes no calls",
            saved: telnyx_for_both(),
            environment: &[("GLOBAL_CALL_PROVIDER", "aws-sns")],
            sms: "Telnyx",
            calls: "GLOBAL_CALL_PROVIDER is set to Amazon SNS, which does not support Call.",
        },
        Installation {
            name: "settings in the environment that are no JSON",
            saved: telnyx_for_both(),
            environment: &[
                ("GLOBAL_SMS_PROVIDER", "Telnyx"),
                ("GLOBAL_SMS_PROVIDER_CONFIG_JSON", "{fromNumber"),
                ("GLOBAL_CALL_PROVIDER", "Telnyx"),
                ("GLOBAL_CALL_PROVIDER_SECRETS_JSON", "key-1"),
            ],
            sms: "GLOBAL_SMS_PROVIDER_CONFIG_JSON must be valid JSON.",
            calls: "GLOBAL_CALL_PROVIDER_SECRETS_JSON is not valid JSON.",
        },
        Installation {
            name: "settings in the environment that are JSON, and no object",
            saved: json!({}),
            environment: &[
                ("GLOBAL_SMS_PROVIDER", "Telnyx"),
                ("GLOBAL_SMS_PROVIDER_CONFIG_JSON", r#"["+15550009999"]"#),
                ("GLOBAL_CALL_PROVIDER", "Telnyx"),
                ("GLOBAL_CALL_PROVIDER_SECRETS_JSON", "7"),
            ],
            sms: "GLOBAL_SMS_PROVIDER_CONFIG_JSON must be a JSON object.",
            calls: "GLOBAL_CALL_PROVIDER_SECRETS_JSON must be a JSON object.",
        },
        Installation {
            name: "a key that is missing in the environment",
            saved: telnyx_for_both(),
            environment: &[
                ("GLOBAL_SMS_PROVIDER", "Telnyx"),
                (
                    "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
                    r#"{"fromNumber":"+15550003333"}"#,
                ),
            ],
            sms: "GLOBAL_SMS_PROVIDER: Telnyx: API Key is required.",
            calls: "Telnyx",
        },
        Installation {
            name: "set in the environment only",
            saved: json!({}),
            environment: &[
                ("GLOBAL_SMS_PROVIDER", "Telnyx"),
                (
                    "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
                    r#"{"fromNumber":"+15550003333"}"#,
                ),
                ("GLOBAL_SMS_PROVIDER_SECRETS_JSON", r#"{"apiKey":"key-2"}"#),
            ],
            sms: "Telnyx",
            calls: NO_ACCOUNT_FOR_CALLS,
        },
    ];
    check(&pool, installations).await
}

/// What a page of the docs shows to set for `channel`: in Docker Compose's file, and in the
/// chart's values, whose secrets stand elsewhere.
fn shown_in(page: &str, channel: &str) -> [Vec<(String, String)>; 2] {
    let variable = format!("GLOBAL_{channel}_PROVIDER");
    let unquoted = |value: &str| value.trim().trim_matches(['\'', '"']).to_owned();
    let compose: Vec<(String, String)> = page
        .lines()
        .filter(|line| line.starts_with(&variable))
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), unquoted(value)))
        .collect();
    let values = format!("\n{}Provider:\n", channel.to_lowercase());
    let values = page.split_once(&values).map_or("", |(_, values)| values);
    let mut chart: Vec<(String, String)> = Vec::new();
    for line in values.lines().take_while(|line| line.starts_with("  ")) {
        for (name, end) in [("  provider: ", ""), ("  configJson: ", "_CONFIG_JSON")] {
            if let Some(value) = line.strip_prefix(name) {
                chart.push((format!("{variable}{end}"), unquoted(value)));
            }
        }
    }
    let secrets = compose
        .iter()
        .filter(|(name, _)| name.ends_with("_SECRETS_JSON"));
    chart.extend(secrets.cloned());
    [compose, chart]
}

/// Whoever takes an example from the docs, in any language, has a provider that can send (#17547).
#[tokio::test]
async fn the_examples_in_the_docs_can_send() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let docs = "../../../packages/App/FeatureSet/Docs/Content";
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join(docs);
    let mut languages = 0;
    for language in std::fs::read_dir(docs)? {
        languages += 1;
        let pages = language?.path().join("self-hosted");
        for (page, channels) in [
            ("sms-and-call-providers.md", vec!["SMS", "CALL"]),
            ("air-gapped-sms-and-calls.md", vec!["CALL"]),
        ] {
            let page = pages.join(page);
            let text = std::fs::read_to_string(&page)?;
            for channel in channels {
                for example in shown_in(&text, channel) {
                    let environment: Vec<(&str, &str)> = example
                        .iter()
                        .map(|(name, value)| (name.as_str(), value.as_str()))
                        .collect();
                    let is_call = channel == "CALL";
                    for settings in read_both_ways(&pool, &environment).await? {
                        let problem = settings.set_up_problem(is_call);
                        assert_eq!(problem, None, "{}: {example:?}", page.display());
                        assert!(settings.channel(is_call).other().is_some());
                    }
                }
            }
        }
    }
    assert!(languages > 1, "the docs are there in {languages} languages");
    Ok(())
}
