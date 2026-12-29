//! The server's SMS provider and its call provider (`GlobalConfigHooks`, Node's
//! `GlobalConfigService`), saved as Admin Dashboard > Settings > Call and SMS sends them: the
//! settings of one provider, and of its secrets those that were typed. What the server has for
//! the other providers stays, and so do the secrets nobody typed.

use crate::support::{refusal, TestResult, World};
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps};
use ou_model_hooks::WebhookAddresses;
use ou_sandbox::{DnsLookup, SandboxError};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

/// The names of the columns of the server's SMS, and of its calls, begin with these.
const CHANNELS: [&str; 2] = ["sms", "call"];

/// A network with a gateway in it that the public internet does not reach.
#[derive(Debug)]
struct Names;

#[async_trait]
impl DnsLookup for Names {
    async fn lookup(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        match host {
            "gateway.corp.example" => Ok(vec![IpAddr::from([10, 20, 30, 40])]),
            _ => Err(SandboxError::HttpError("no such host".to_string())),
        }
    }
}

struct Server {
    world: World,
    admin: InteractionProps,
}

impl Server {
    async fn start() -> TestResult<Option<Self>> {
        let addresses = WebhookAddresses::default().with_dns(Arc::new(Names));
        let world = World::with(|deps| deps.with_webhook_addresses(addresses)).await?;
        let Some(world) = world else {
            return Ok(None);
        };
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1) ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::nil())
        .execute(&world.pool)
        .await?;
        let admin = InteractionProps::master_admin(Some(world.owner.to_string()));
        Ok(Some(Self { world, admin }))
    }

    /// Saves these columns of `channel`, each by the end of its name.
    async fn write<const N: usize>(
        &self,
        channel: &str,
        columns: [(&str, Value); N],
    ) -> Result<u64, DbError> {
        let data = columns
            .into_iter()
            .map(|(column, value)| (format!("{channel}{column}"), value))
            .collect();
        self.world
            .update("GlobalConfig", &[Uuid::nil()], data, &self.admin)
            .await
    }

    /// Saves what the form sends: the provider, its settings, and the secrets that were typed.
    async fn save(
        &self,
        channel: &str,
        provider: &str,
        settings: Value,
        typed: Value,
    ) -> Result<u64, DbError> {
        let chosen = ("Provider", json!(provider));
        let settings = ("ProviderConfig", json!({ provider: settings }));
        if typed == json!({}) {
            return self.write(channel, [chosen, settings]).await;
        }
        let typed = json!({ provider: typed }).to_string();
        self.write(
            channel,
            [chosen, settings, ("ProviderSecrets", json!(typed))],
        )
        .await
    }

    /// What `channel` has: the provider, all settings and all secrets, as the server reads them.
    async fn saved(&self, channel: &str) -> TestResult<(Value, Value, Value)> {
        let columns = ["Provider", "ProviderConfig", "ProviderSecrets"]
            .map(|column| format!("{channel}{column}"));
        let select = columns
            .iter()
            .map(|column| (column.clone(), Value::Bool(true)))
            .collect();
        let row = self
            .world
            .svc
            .find_one_by_id(
                find_table("GlobalConfig").ok_or("no table")?,
                Uuid::nil(),
                Some(&select),
                &InteractionProps::root(),
            )
            .await?
            .ok_or("no settings")?;
        let [provider, settings, secrets] =
            columns.map(|column| row.get(&column).cloned().unwrap_or_default());
        let secrets = match secrets.as_str() {
            Some(text) => serde_json::from_str(text)?,
            None => secrets,
        };
        Ok((provider, settings, secrets))
    }
}

#[tokio::test]
async fn the_provider_an_admin_goes_back_to_has_its_settings_and_secrets() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let plivo = json!({"authId": "MA123", "fromNumber": "+14155550100"});
    let telnyx = json!({"fromNumber": "+14155550101", "connectionId": "149"});
    for channel in CHANNELS {
        server
            .save(
                channel,
                "Plivo",
                plivo.clone(),
                json!({"authToken": "plivo-token"}),
            )
            .await?;
        server
            .save(
                channel,
                "Telnyx",
                telnyx.clone(),
                json!({"apiKey": "telnyx-key"}),
            )
            .await?;
        let settings = json!({"Plivo": plivo, "Telnyx": telnyx});
        let secrets =
            json!({"Plivo": {"authToken": "plivo-token"}, "Telnyx": {"apiKey": "telnyx-key"}});
        assert_eq!(
            server.saved(channel).await?,
            (json!("Telnyx"), settings.clone(), secrets.clone())
        );

        // The way back: the form knows the settings, and shows an empty field for the token.
        server
            .save(channel, "Plivo", plivo.clone(), json!({}))
            .await?;
        assert_eq!(
            server.saved(channel).await?,
            (json!("Plivo"), settings.clone(), secrets.clone())
        );

        // A new number is Plivo's alone, and Twilio's settings are in columns of their own.
        let moved = json!({"authId": "MA123", "fromNumber": "+14155550102"});
        server
            .save(channel, "Plivo", moved.clone(), json!({}))
            .await?;
        server
            .write(channel, [("Provider", json!("Twilio"))])
            .await?;
        assert_eq!(
            server.saved(channel).await?,
            (
                json!("Twilio"),
                json!({"Plivo": moved, "Telnyx": telnyx}),
                secrets
            )
        );
    }
    Ok(())
}

#[tokio::test]
async fn one_typed_secret_leaves_the_providers_others_as_they_are() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let vonage = json!({"apiKey": "abcd1234", "fromNumber": "+14155550100"});
    let template = json!({
        "url": "http://gateway.corp.example/send", "authType": "Bearer",
        "tokenAuthMode": "oauth2-client-credentials", "oauth2ClientId": "oneuptime",
        "tokenUrl": "http://gateway.corp.example/token",
    });
    for channel in CHANNELS {
        for (provider, settings, first, typed, both) in [
            (
                "Vonage",
                &vonage,
                json!({"apiSecret": "api-secret"}),
                json!({"signatureSecret": "signature"}),
                json!({"apiSecret": "api-secret", "signatureSecret": "signature"}),
            ),
            (
                "HTTP Template",
                &template,
                json!({"authToken": "bearer", "oauth2ClientSecret": "client-secret"}),
                json!({"authToken": "new bearer"}),
                json!({"authToken": "new bearer", "oauth2ClientSecret": "client-secret"}),
            ),
        ] {
            server
                .save(channel, provider, settings.clone(), first)
                .await?;
            server
                .save(channel, provider, settings.clone(), typed)
                .await?;
            let (_, _, secrets) = server.saved(channel).await?;
            assert_eq!(secrets[provider], both, "{channel}: {provider}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_secret_is_kept_replaced_or_deleted_as_it_is_sent() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let sinch = json!({"region": "eu", "servicePlanId": "plan"});
    let both = json!({"apiToken": "token", "applicationSecret": "app-secret"});
    let snpp = json!({"password": "pager"});
    server
        .save("sms", "SNPP", json!({"host": "10.0.0.7"}), snpp.clone())
        .await?;
    server.save("sms", "Sinch", sinch, both.clone()).await?;
    let saved = json!({"SNPP": snpp, "Sinch": both});
    for (sent, expected) in [
        // Nothing, or nothing that is JSON, says nothing.
        (json!(""), saved.clone()),
        (json!("token"), saved.clone()),
        (json!("{}"), saved.clone()),
        (
            json!({"Sinch": {"apiToken": "", "applicationSecret": "  "}}),
            saved.clone(),
        ),
        (
            json!({"Sinch": {"apiToken": "new token"}}),
            json!({"SNPP": snpp, "Sinch": {"apiToken": "new token", "applicationSecret": "app-secret"}}),
        ),
        (
            json!({"Sinch": {"apiToken": null}}),
            json!({"SNPP": snpp, "Sinch": {"applicationSecret": "app-secret"}}),
        ),
        (
            json!({"Sinch": {"applicationSecret": null}}),
            json!({"SNPP": snpp}),
        ),
        (json!({"SNPP": null}), Value::Null),
        (json!({"Sinch": both}), json!({"Sinch": both})),
        (Value::Null, Value::Null),
    ] {
        // The form sends them as JSON text.
        let text = match &sent {
            Value::Object(_) => json!(sent.to_string()),
            _ => sent.clone(),
        };
        server.write("sms", [("ProviderSecrets", text)]).await?;
        let (_, settings, secrets) = server.saved("sms").await?;
        assert_eq!(secrets, expected, "after {sent}");
        assert_eq!(
            settings["SNPP"],
            json!({"host": "10.0.0.7"}),
            "after {sent}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn settings_sent_without_a_providers_name_are_the_chosen_ones() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    for channel in CHANNELS {
        let flat = json!({"fromNumber": "+14155550100"});
        server
            .write(
                channel,
                [
                    ("Provider", json!("Telnyx")),
                    ("ProviderConfig", flat.clone()),
                    (
                        "ProviderSecrets",
                        json!({"apiKey": "key"}).to_string().into(),
                    ),
                ],
            )
            .await?;
        // The provider that is chosen already, too.
        let key = json!({"publicKey": "public"}).to_string();
        server
            .write(channel, [("ProviderSecrets", key.into())])
            .await?;
        assert_eq!(
            server.saved(channel).await?,
            (
                json!("Telnyx"),
                json!({"Telnyx": flat}),
                json!({"Telnyx": {"apiKey": "key", "publicKey": "public"}}),
            ),
            "{channel}"
        );
        // `null` deletes one provider's settings, or everybody's.
        server
            .save(channel, "Plivo", json!({"authId": "MA123"}), json!({}))
            .await?;
        for (sent, expected) in [
            (
                json!({"Telnyx": null}),
                json!({"Plivo": {"authId": "MA123"}}),
            ),
            (json!({}), json!({"Plivo": {"authId": "MA123"}})),
            (Value::Null, Value::Null),
        ] {
            server.write(channel, [("ProviderConfig", sent)]).await?;
            assert_eq!(server.saved(channel).await?.1, expected, "{channel}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_setting_that_can_never_work_is_refused_in_nodes_words() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let bad_region = "is not a valid AWS Region code (for example us-east-1 or us-gov-west-1).";
    let not_allowed =
        "Webhook URL points to a private, loopback, or link-local address and is not allowed.";
    let before = (server.saved("sms").await?, server.saved("call").await?);
    for (channel, provider, settings, sentence) in [
        (
            "sms",
            "SMPP",
            json!({"host": "10.0.0.7", "port": 70000}),
            "SMPP: Port must be an integer between 1 and 65535.".to_string(),
        ),
        (
            "call",
            "SIP Voice Gateway",
            json!({"gatewayUrl": "http://10.0.0.7", "sipPbxPort": "0"}),
            "SIP Voice Gateway: SIP PBX Port must be an integer between 1 and 65535.".to_string(),
        ),
        (
            "sms",
            "Amazon SNS",
            json!({"region": "us-east"}),
            format!("Amazon SNS: \"us-east\" {bad_region}"),
        ),
        (
            "call",
            "AWS End User Messaging",
            json!({"region": "mars-1"}),
            format!("AWS End User Messaging: \"mars-1\" {bad_region}"),
        ),
        (
            "sms",
            "Sinch",
            json!({"region": "de"}),
            "Sinch: Region must be one of us, eu, au, br, ca.".to_string(),
        ),
        (
            "call",
            "Sinch",
            json!({"region": "de"}),
            "Sinch: Region must be one of us, eu, au, br, ca.".to_string(),
        ),
        (
            "sms",
            "Gateway",
            json!({"url": "gateway.corp.example"}),
            "Gateway URL must be a valid http:// or https:// URL.".to_string(),
        ),
        (
            "call",
            "HTTP Template",
            json!({"callUrl": "http://169.254.169.254/latest"}),
            not_allowed.to_string(),
        ),
        (
            "sms",
            "SNPP",
            json!({"host": "localhost"}),
            not_allowed.to_string(),
        ),
        (
            "sms",
            "SMPP",
            json!({"host": "127.0.0.1@gateway.corp.example"}),
            "Server host is not valid.".to_string(),
        ),
        (
            "sms",
            "SMPP",
            json!({"host": "gateway.corp.example#x"}),
            "Server host is not valid.".to_string(),
        ),
        (
            "sms",
            "SNPP",
            json!({"host": "gateway.corp.example/path"}),
            "Server host is not valid.".to_string(),
        ),
        (
            "sms",
            "SNPP",
            json!({"host": "gateway.corp.example?q=1"}),
            "Server host is not valid.".to_string(),
        ),
        (
            "sms",
            "SNPP",
            json!({"host": "gateway.corp.example\\x"}),
            "Server host is not valid.".to_string(),
        ),
        (
            "sms",
            "SMPP",
            json!({"host": "gateway corp.example"}),
            "Server host is not valid.".to_string(),
        ),
        (
            "call",
            "Gateway",
            json!({"url": "http://nowhere.corp.example"}),
            "Webhook URL hostname could not be resolved via DNS.".to_string(),
        ),
        (
            "sms",
            "Amazon SNS",
            json!({"region": "us-east-1", "authenticationType": "IAM Role"}),
            "Amazon SNS: Authentication Type must be \"Access Key\" or \"Server IAM Role\"."
                .to_string(),
        ),
    ] {
        let saved = server
            .save(channel, provider, settings.clone(), json!({}))
            .await;
        assert_eq!(refusal(saved), sentence, "{provider}: {settings}");
    }
    let after = (server.saved("sms").await?, server.saved("call").await?);
    assert_eq!(after, before);
    Ok(())
}

/// Each of the two variables decides for its own channel. What was saved for it stays for the day
/// the variable is taken out.
#[tokio::test]
async fn a_provider_that_a_variable_names_is_not_changed_and_the_other_channels_is() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    for (variable, named, other) in [
        ("GLOBAL_SMS_PROVIDER", "sms", "call"),
        ("GLOBAL_CALL_PROVIDER", "call", "sms"),
    ] {
        std::env::set_var(variable, "gateway");
        let before = server.saved(named).await?;
        let plivo = json!({"authId": "MA123", "fromNumber": "+14155550100"});
        let token = json!({"authToken": "plivo-token"});
        let why = refusal(server.save(named, "Plivo", plivo, token).await);
        assert!(
            why.contains(&format!("set by {variable} in config.env")),
            "{why}"
        );
        assert_eq!(server.saved(named).await?, before, "{variable}");

        let telnyx = json!({"fromNumber": "+14155550101", "connectionId": "149"});
        let key = json!({"apiKey": "telnyx-key"});
        server.save(other, "Telnyx", telnyx, key).await?;
        assert_eq!(server.saved(other).await?.0, json!("Telnyx"), "{variable}");
        std::env::remove_var(variable);
    }
    Ok(())
}

#[tokio::test]
async fn the_servers_own_aws_role_leaves_no_access_key_behind() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    for channel in CHANNELS {
        let provider = "AWS End User Messaging";
        let with_key = json!({"region": "us-east-1", "accessKeyId": "AKIAIOSFODNN7EXAMPLE"});
        let secrets = json!({"secretAccessKey": "aws-secret", "webhookVerifyToken": "verify"});
        server
            .save(channel, provider, with_key.clone(), secrets)
            .await?;
        let with_role = json!({
            "region": "us-east-1", "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
            "authenticationType": "Server IAM Role",
        });
        server.save(channel, provider, with_role, json!({})).await?;
        assert_eq!(
            server.saved(channel).await?,
            (
                json!(provider),
                json!({provider: {"region": "us-east-1", "authenticationType": "Server IAM Role"}}),
                json!({provider: {"webhookVerifyToken": "verify"}}),
            ),
            "{channel}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_gateway_saved_without_a_secret_is_given_one_and_keeps_it() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let gateway = json!({"url": "http://gateway.corp.example/oneuptime"});
    server
        .save("call", "Gateway", gateway.clone(), json!({}))
        .await?;
    let (_, _, secrets) = server.saved("call").await?;
    let secret = secrets["Gateway"]["secret"].as_str().unwrap_or_default();
    assert_eq!(secret.len(), 64, "{secrets}");
    server.save("call", "Gateway", gateway, json!({})).await?;
    assert_eq!(server.saved("call").await?.2, secrets);
    Ok(())
}

#[tokio::test]
async fn aws_and_azure_server_providers_auto_generate_and_keep_delivery_report_secrets(
) -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);

    // AWS End User Messaging saved without webhookVerifyToken gets a 64-char hex token and keeps it.
    let aws = json!({"region": "us-east-1", "accessKeyId": "AKIAIOSFODNN7EXAMPLE"});
    server
        .save(
            "sms",
            "AWS End User Messaging",
            aws.clone(),
            json!({"secretAccessKey": "aws-sec"}),
        )
        .await?;
    let (_, _, aws_secrets) = server.saved("sms").await?;
    let aws_token = aws_secrets["AWS End User Messaging"]["webhookVerifyToken"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(aws_token.len(), 64, "{aws_secrets}");
    server
        .save("sms", "AWS End User Messaging", aws, json!({}))
        .await?;
    assert_eq!(
        server.saved("sms").await?.2["AWS End User Messaging"]["webhookVerifyToken"],
        aws_token
    );

    // Azure Communication Services saved without webhookSecret gets a 64-char hex secret and keeps it.
    let azure = json!({"endpoint": "https://gateway.corp.example", "fromNumber": "+14155550100"});
    server
        .save(
            "sms",
            "Azure Communication Services",
            azure.clone(),
            json!({"accessKey": "az-key"}),
        )
        .await?;
    let (_, _, az_secrets) = server.saved("sms").await?;
    let az_token = az_secrets["Azure Communication Services"]["webhookSecret"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(az_token.len(), 64, "{az_secrets}");
    server
        .save("sms", "Azure Communication Services", azure, json!({}))
        .await?;
    assert_eq!(
        server.saved("sms").await?.2["Azure Communication Services"]["webhookSecret"],
        az_token
    );
    Ok(())
}
