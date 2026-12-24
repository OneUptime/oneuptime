use super::*;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::error::Error;

/// Connections, and what Node's `CloudConnectionService` stored of each or refused it with. One
/// that is `stored` already is changed. `{{private key}}` is a key as a JSON text has it.
const NODE: &str = include_str!("../../../tests/fixtures/node_cloud_connections.json");
/// The fields of the Dashboard's forms, written by `RustConnectionFieldsGuard.test.ts`.
const FORMS: &str = include_str!("../../../tests/fixtures/cloud_connection_fields.json");

/// A private key that nobody uses, as a JSON text has it.
pub(crate) fn fresh_private_key() -> Result<String, Box<dyn Error>> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let key = STANDARD.encode(der.as_ref());
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\\n{key}\\n-----END PRIVATE KEY-----"
    ))
}

#[test]
fn a_connection_is_stored_or_refused_as_node_did() -> Result<(), Box<dyn Error>> {
    let key = fresh_private_key()?.replace('\\', "\\\\");
    let cases: Vec<Value> = serde_json::from_str(&NODE.replace("{{private key}}", &key))?;
    let object = |value: &Value| value.as_object().cloned().unwrap_or_default();
    let mut wrong = Vec::new();
    for case in &cases {
        let given = &case["given"];
        let (config, secrets) = (given.get("config"), given.get("secrets"));
        let provider_of = |of: &Value| of["provider"].as_str().unwrap_or_default().to_string();
        let answer = match case.get("stored") {
            None => new_connection(&provider_of(given), config, secrets),
            Some(stored) => changed_connection(
                &provider_of(stored),
                (&object(&stored["config"]), &object(&stored["secrets"])),
                (config, secrets),
            ),
        };
        let is_same = match &answer {
            Ok(saved) => {
                case["config"] == json!(saved.config)
                    && case["secrets"] == json!(saved.secrets)
                    && case.get("name").is_none_or(|name| *name == saved.name)
                    && case.get("provider").is_none_or(|of| *of == saved.provider)
            }
            Err(DbError::BadData(refusal)) => case["refuses"] == **refusal,
            Err(_) => false,
        };
        if !is_same {
            let answer = answer.map(|saved| (saved.name, json!(saved.config)));
            wrong.push(format!(
                "{}\n   Node: {case}\n   here: {answer:?}",
                case["what"]
            ));
        }
    }
    assert!(cases.len() > 250, "only {} cases", cases.len());
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}

#[test]
fn a_connection_has_the_settings_of_its_form() -> Result<(), Box<dyn Error>> {
    let fields = |fields: &[Field]| -> Vec<Value> {
        fields
            .iter()
            .map(|field| {
                json!({
                    "key": field.shape.key,
                    "title": field.shape.title,
                    "kind": match field.shape.kind {
                        FieldKind::Dropdown(options) => json!(options),
                        kind => json!(format!("{kind:?}").to_lowercase()),
                    },
                    "isNeeded": field.shape.required,
                    "default": field.default,
                    "signsInWith": field.method.iter().collect::<Vec<_>>(),
                })
            })
            .collect()
    };
    let clouds: Vec<Value> = CLOUDS
        .iter()
        .map(|cloud| {
            json!({
                "of": cloud.provider,
                "title": cloud.title,
                "signsInWith": cloud.methods,
                "settings": fields(cloud.settings),
                "credentials": fields(cloud.credentials),
            })
        })
        .collect();
    let forms: Vec<Value> = serde_json::from_str(FORMS)?;
    for (cloud, form) in clouds.iter().zip(&forms) {
        assert_eq!(cloud, form, "{}", form["of"]);
    }
    assert_eq!(clouds.len(), forms.len());
    Ok(())
}
