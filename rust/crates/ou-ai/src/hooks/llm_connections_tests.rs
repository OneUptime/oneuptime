use super::*;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::json;
use std::error::Error;

/// Connections, and what Node's `LlmObservabilityConnectionService` stored of each or refused it
/// with. One that is `stored` already is changed. `{{private key}}` is a key as a JSON text has
/// it. Unlike Node, another address asks for the credential again.
const NODE: &str = include_str!("../../tests/fixtures/node_llm_connections.json");

/// A private key that nobody uses, as a JSON text in a JSON text has it.
fn fresh_private_key() -> Result<String, Box<dyn Error>> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let key = STANDARD.encode(der.as_ref());
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\\\\n{key}\\\\n-----END PRIVATE KEY-----"
    ))
}

#[test]
fn a_connection_is_stored_or_refused_as_node_did() -> Result<(), Box<dyn Error>> {
    let node = NODE.replace("{{private key}}", &fresh_private_key()?);
    let cases: Vec<Value> = serde_json::from_str(&node)?;
    let object = |value: &Value| value.as_object().cloned().unwrap_or_default();
    let mut wrong = Vec::new();
    for case in &cases {
        let given = object(&case["given"]);
        // A save that sends no settings is not checked: what is stored stays, as it did in Node.
        let is_unchecked = !given.contains_key("config") && !given.contains_key("secrets");
        if let (true, Some(stored)) = (is_unchecked, case.get("stored")) {
            assert_eq!(case["config"], stored["config"], "{}", case["what"]);
            continue;
        }
        let answer = match case.get("stored") {
            None => new_connection(&given),
            Some(stored) => {
                changed_connection(&object(stored), &given).map(|(settings, _)| settings)
            }
        };
        let is_same = match &answer {
            Ok(settings) => {
                case["config"] == json!(settings.config)
                    && case["secrets"] == json!(settings.secrets)
                    && case
                        .get("provider")
                        .is_none_or(|of| of == settings.provider.as_str())
            }
            Err(DbError::BadData(refusal)) => case["refuses"] == **refusal,
            Err(_) => false,
        };
        if !is_same {
            let answer = answer.map(|settings| json!(settings.config));
            wrong.push(format!(
                "{}\n   Node: {case}\n   here: {answer:?}",
                case["what"]
            ));
        }
    }
    assert!(cases.len() > 200, "only {} cases", cases.len());
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn refusal<T>(answer: Result<T, DbError>) -> String {
    answer
        .err()
        .map_or_else(String::new, |error| error.to_string())
}

#[test]
fn a_new_connection_has_what_it_reads_with() -> Result<(), DbError> {
    let readers = "Who can read conversations must be 'admins' or 'everyone'.";
    for (connection, refused) in [
        (
            json!({ "provider": "acme" }),
            LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE,
        ),
        (json!({}), LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE),
        (
            json!({ "provider": "openai", "secrets": "" }),
            "Admin key is required for OpenAI.",
        ),
        (
            json!({ "provider": "openai", "secrets": { "a": 1 } }),
            "Credentials contains an unknown setting \"a\" for OpenAI.",
        ),
        (
            json!({ "provider": "openai", "config": "[]" }),
            "Settings must be a JSON object.",
        ),
        (
            json!({ "provider": "openai", "conversationReaders": "" }),
            readers,
        ),
    ] {
        assert_eq!(refusal(new_connection(&row(connection))), refused);
    }
    let bedrock = new_connection(&row(json!({
        "provider": "aws-bedrock",
        "config": { "accessKeyId": "AKIAEXAMPLEEXAMPLE01" },
        "secrets": { "secretAccessKey": "0123456789012345678901234567890123456789" },
        "conversationReaders": "admins",
    })))?;
    // The Region the form starts with, for a client that sends none.
    assert_eq!(bedrock.config["regions"], "us-east-1");
    Ok(())
}

/// The settings a save sends are all of them; a credential it does not send is kept.
#[test]
fn a_changed_connection_is_checked_with_what_it_keeps() -> Result<(), DbError> {
    let secrets = json!({ "secretAccessKey": "0123456789012345678901234567890123456789" });
    let stored = row(json!({
        "provider": "aws-bedrock",
        "config": { "accessKeyId": "AKIAEXAMPLEEXAMPLE01", "regions": "eu-west-1" },
        "secrets": secrets.to_string(),
    }));
    let sent = json!({ "accessKeyId": "AKIAEXAMPLEEXAMPLE01", "regions": "us-west-2" });
    let (saved, _) = changed_connection(&stored, &row(json!({ "config": sent })))?;
    assert_eq!(json!(saved.config), sent);
    assert_eq!(json!(saved.secrets), secrets);
    for (sent, refused) in [
        (
            json!({ "secrets": { "secretAccessKey": null } }),
            "Secret access key is required for Amazon Bedrock.",
        ),
        (
            json!({ "config": { "regions": "us-west-2" } }),
            "Access key ID is required for Amazon Bedrock.",
        ),
    ] {
        assert_eq!(refusal(changed_connection(&stored, &row(sent))), refused);
    }
    Ok(())
}

#[test]
fn only_other_settings_or_credentials_may_be_another_account() -> Result<(), DbError> {
    let bedrock = |config: Value, key: &str| {
        let secrets = json!({ "secretAccessKey": key }).to_string();
        row(json!({ "provider": "aws-bedrock", "config": config, "secrets": secrets }))
    };
    let key_id = "AKIAEXAMPLE123456789";
    // Stored by an older OneUptime: without the Region it is read in.
    let stored = bedrock(json!({ "accessKeyId": key_id }), "a made-up secret");
    for (config, key, is_another) in [
        (json!({ "accessKeyId": key_id }), "", false),
        (
            json!({ "accessKeyId": key_id, "regions": "us-east-1" }),
            "a made-up secret",
            false,
        ),
        (
            json!({ "accessKeyId": key_id, "regions": "eu-central-1" }),
            "",
            true,
        ),
        (json!({ "accessKeyId": key_id }), "another secret", true),
    ] {
        let (_, answer) = changed_connection(&stored, &bedrock(config.clone(), key))?;
        assert_eq!(answer, is_another, "{config} {key}");
    }
    Ok(())
}
