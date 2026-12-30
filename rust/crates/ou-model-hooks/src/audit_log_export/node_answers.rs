//! What a save of an export keeps and refuses, held to what Node's `AuditLogExportService` did and
//! to the Dashboard's form.

use super::*;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::json;
use std::error::Error;

/// Exports, and what Node stored of each or refused it with. One that is `stored` already is
/// changed: where that is a change of its address, its credential is given with it, as the server
/// asks for (`crate::saved_credentials`). `{{private key}}` is a key as a JSON text has it.
const NODE: &str = include_str!("../../tests/fixtures/node_audit_log_exports.json");
/// The fields of the Dashboard's form, written by `RustConnectionFieldsGuard.test.ts`.
const FORMS: &str = include_str!("../../tests/fixtures/audit_log_export_fields.json");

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
fn an_export_is_stored_or_refused_as_node_did() -> Result<(), Box<dyn Error>> {
    let node = NODE.replace("{{private key}}", &fresh_private_key()?);
    let cases: Vec<Value> = serde_json::from_str(&node)?;
    let object = |value: &Value| value.as_object().cloned().unwrap_or_default();
    let mut wrong = Vec::new();
    for case in &cases {
        let given = object(&case["given"]);
        let answer = match case.get("stored") {
            None => ExportSettings::of_new(&given),
            Some(stored) => ExportSettings::of_changed(&object(stored), &given),
        };
        let is_same = match &answer {
            Ok(saved) => {
                case["config"] == json!(saved.config) && case["secrets"] == json!(saved.secrets)
            }
            Err(DbError::BadData(refusal)) => case["refuses"] == **refusal,
            Err(_) => false,
        };
        if !is_same {
            wrong.push(format!(
                "{}\n   Node: {case}\n   here: {answer:?}",
                case["what"]
            ));
        }
    }
    assert!(cases.len() > 500, "only {} cases", cases.len());
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// A setting or a credential as the form describes it. What another choice asks for is compared
/// on its own; so is a default, which is read when the export is sent.
fn described(field: &ConnectorField) -> Value {
    let range = NUMBERS.iter().find(|number| number.0 == field.key);
    json!({
        "key": field.key,
        "title": field.title,
        "kind": match field.kind {
            FieldKind::Dropdown(options) => json!(options),
            _ if range.is_some() => json!("number"),
            kind => json!(format!("{kind:?}").to_lowercase()),
        },
        "isNeeded": field.required,
        "range": range.map(|(_, _, least, most)| format!("{least} to {most}")),
    })
}

#[test]
fn an_export_has_the_settings_of_its_form() -> Result<(), Box<dyn Error>> {
    let forms: Vec<Value> = serde_json::from_str(FORMS)?;
    let kinds: Vec<&Value> = forms.iter().map(|form| &form["of"]).collect();
    assert_eq!(json!(kinds), json!(DESTINATIONS.map(|one| one.kind)));
    for (destination, form) in DESTINATIONS.iter().zip(&forms) {
        assert_eq!(form["title"], destination.title);
        let asked = |part: &str| form[part].as_array().cloned().unwrap_or_default();
        for (part, fields) in [
            ("settings", destination.config),
            ("credentials", destination.secrets),
        ] {
            let mut asked = asked(part);
            for field in &mut asked {
                let range = field["range"].as_array();
                let range = range.map(|range| format!("{} to {}", range[0], range[1]));
                field["range"] = json!(range);
                let left = field.as_object_mut().ok_or("a field is an object")?;
                left.remove("default");
                left.remove("onlyFor");
            }
            let here: Vec<Value> = fields.iter().map(described).collect();
            assert_eq!(json!(here), json!(asked), "{}: {part}", destination.kind);
        }
        // With each choice of the form, what is asked for besides it.
        for choice in &asked("settings") {
            let (Some(chosen), Some(options)) = (choice["key"].as_str(), choice["kind"].as_array())
            else {
                continue;
            };
            for option in options {
                let config = PgRow::from_iter([(chosen.to_string(), option.clone())]);
                for field in asked("settings").iter().chain(&asked("credentials")) {
                    let Some(only_for) = field["onlyFor"].get(chosen).and_then(Value::as_array)
                    else {
                        continue;
                    };
                    let key = field["key"].as_str().unwrap_or_default();
                    let is_asked = only_for.contains(option);
                    assert_eq!(is_asked_for(key, &config), is_asked, "{key} for {option}");
                    let default = choice["default"].as_str().unwrap_or_default();
                    assert_eq!(setting(&PgRow::new(), chosen), default);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_record_version_is_one_that_there_is() {
    for (picked, version) in [(json!(1), 1), (json!("2"), 2), (json!(" 3 "), 3)] {
        assert_eq!(read_record_version(&picked).ok(), Some(version));
    }
    for picked in [
        json!(0),
        json!(4),
        json!(2.5),
        json!(""),
        json!("two"),
        json!(true),
        Value::Null,
    ] {
        let refused = read_record_version(&picked).map_err(|error| error.to_string());
        let said = "Record Version must be 1, 2 or 3.";
        assert!(
            refused
                .as_ref()
                .is_err_and(|refusal| refusal.contains(said)),
            "{picked}: {refused:?}"
        );
    }
}
