//! The providers the installation itself sends SMS and places calls through, as the admin
//! dashboard saves them and Node read them (#17193): under each provider's name, for each channel
//! or for one that both use. The app and the workers read them each in their own way.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_store::GLOBAL_CONFIG_ID;
use ou_notifications::telephony_config::{
    load_server_telephony_config_via_service, load_server_telephony_config_with_pool,
    ServerTelephonyConfig,
};
use ou_notifications::voice_sms::OutgoingMessage;
use ou_notifications::TelephonyProviderKind;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Answer, FakeServer, TestResult};
use crate::telephony_support::{dispatcher_asking, PUBLIC_URL};

const TO: &str = "+15552223333";
const OLD_GATEWAY: &str = "https://gateway.example.com/hook";

/// What an admin saved for the SMS, or for the calls: the provider, its settings and its secrets.
type Saved = (Option<&'static str>, Value, Value);

async fn save(
    pool: &PgPool,
    sms: &Saved,
    calls: &Saved,
    old_gateway: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let settings = |saved: &Saved| (!saved.1.is_null()).then(|| saved.1.clone());
    let secrets = |saved: &Saved| (!saved.2.is_null()).then(|| saved.2.to_string());
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "smsProvider", "smsProviderConfig", "smsProviderSecrets",
               "callProvider", "callProviderConfig", "callProviderSecrets",
               "callAndSmsProvider", "callAndSmsGatewayUrl", "callAndSmsGatewaySecret",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::try_parse(GLOBAL_CONFIG_ID)?)
    .bind(sms.0)
    .bind(settings(sms))
    .bind(secrets(sms))
    .bind(calls.0)
    .bind(settings(calls))
    .bind(secrets(calls))
    .bind(old_gateway.map_or("Twilio", |_| "Gateway"))
    .bind(old_gateway)
    .bind(old_gateway.map(|_| "the secret of the gateway"))
    .execute(pool)
    .await?;
    Ok(())
}

/// The settings as the app reads them, and as the workers do.
async fn read_both_ways(
    pool: &PgPool,
    environment: &(dyn Fn(&str) -> Option<String> + Sync),
) -> [ServerTelephonyConfig; 2] {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    [
        load_server_telephony_config_via_service(&service, environment).await,
        load_server_telephony_config_with_pool(pool, environment, |secret| secret).await,
    ]
}

/// The account an SMS or a call goes out on: what its provider is signed in to with, or why there
/// is none.
async fn account_of(
    settings: &ServerTelephonyConfig,
    is_call: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let provider = if is_call {
        &settings.call_alt_provider
    } else {
        &settings.sms_alt_provider
    };
    let provider = provider.clone().ok_or("no provider")?;
    let server = FakeServer::start(vec![Answer::json(200, &json!({ "id": "message-1" }))]).await?;
    let message = provider.for_message(OutgoingMessage {
        is_call,
        public_url: PUBLIC_URL,
        log: Some(("log-1".to_owned(), "token-1")),
        ..OutgoingMessage::default()
    });
    let sent = dispatcher_asking(&server.base)?
        .dispatch(&message, TO, "Disk full", is_call)
        .await;
    Ok(match sent {
        Ok(_) => server.request(0)?.header("authorization").to_owned(),
        Err(refused) => refused.to_string(),
    })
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
        save(&pool, &sms, &calls, None).await?;
        for settings in read_both_ways(&pool, &|_| None).await {
            for (is_call, account) in [false, true].into_iter().zip(&expected) {
                let used = account_of(&settings, is_call).await?;
                assert_eq!(used, *account, "{name}, a call: {is_call}");
            }
        }
    }

    // What the environment names comes first, for its channel alone.
    let calls = (Some("Plivo"), plivo, plivo_key);
    save(&pool, &(Some("Telnyx"), telnyx, telnyx_key), &calls, None).await?;
    let environment = |name: &str| {
        let value = match name {
            "GLOBAL_SMS_PROVIDER" => "Telnyx",
            "GLOBAL_SMS_PROVIDER_CONFIG_JSON" => r#"{"fromNumber":"+15550003333"}"#,
            "GLOBAL_SMS_PROVIDER_SECRETS_JSON" => r#"{"apiKey":"key-of-the-environment"}"#,
            _ => return None,
        };
        Some(value.to_owned())
    };
    for settings in read_both_ways(&pool, &environment).await {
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
    for channel in [nothing, chosen_again] {
        save(&pool, &channel, &channel, Some(OLD_GATEWAY)).await?;
        for settings in read_both_ways(&pool, &|_| None).await {
            for provider in [&settings.sms_alt_provider, &settings.call_alt_provider] {
                let provider = provider.as_ref().ok_or("no provider")?;
                assert_eq!(provider.kind, TelephonyProviderKind::Gateway);
                assert_eq!(provider.base_url, OLD_GATEWAY);
                assert_eq!(provider.api_key, "the secret of the gateway");
            }
        }
    }
    Ok(())
}
