//! The switches that stop what OneUptime opens by itself
//! (`ou_config::automatic_records::AutomaticRecord`) hold for whatever opens it (#20674).

use crate::feed_event_types::read_sources;
use crate::support::TestResult;
use std::path::Path;

/// How a file asks whether the server opens such records by itself, or was told so by who did.
const ASKS: [&str; 2] = ["opens_automatically(", "holds_incidents_back"];

/// The files whose records are stored as created automatically though somebody asks for them. The
/// switches do not stop those.
const ASKED_FOR: [(&str, &str); 2] = [
    (
        "ou-domain-platform/src/security_case_incident_links.rs",
        "a person, or a step of a security playbook, declares the incident of a case",
    ),
    (
        "ou-workers/src/executors/server_alert_destinations/project_alerts.rs",
        "the server's administrator has its alerts opened in a project",
    ),
];

/// Whether `code` stores a record as created automatically.
fn stores_as_automatic(code: &str) -> bool {
    let mut stored = code.split("\"isCreatedAutomatically\"").skip(1);
    stored.any(|after| {
        let is_said_first = |after: &str| {
            ["json!(true)", "true", "Value::Bool(true)"]
                .iter()
                .any(|value| after.starts_with(value))
        };
        let after = after.trim_start_matches(".to_string()");
        let after = after.trim_start_matches(".into()");
        let value = after.trim_start().strip_prefix([',', ':']);
        value.is_some_and(|value| is_said_first(value.trim_start()))
    })
}

#[test]
fn whatever_opens_a_record_by_itself_asks_whether_the_server_does() -> TestResult {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    // The Enterprise workspace is not in every copy of the source.
    let enterprise = crates.join("../../ee/Rust");
    let mut stored = Vec::new();
    for folder in [&crates, &enterprise] {
        if !folder.is_dir() {
            continue;
        }
        read_sources(folder, |file, code| {
            if stores_as_automatic(code) {
                let file = file.strip_prefix(folder)?.display().to_string();
                stored.push((file, ASKS.iter().any(|asks| code.contains(asks))));
            }
            Ok(())
        })?;
    }
    let is_listed = |file: &str| ASKED_FOR.iter().any(|(listed, _)| *listed == file);
    let unasked: Vec<&str> = stored
        .iter()
        .filter(|(file, asks)| !asks && !is_listed(file))
        .map(|(file, _)| file.as_str())
        .collect();
    assert!(
        unasked.is_empty(),
        "{unasked:?}: ask EnvSource::opens_automatically before such a record is opened, and take \
         one that is not opened for not opened; or say in ASKED_FOR who asks for it"
    );
    let gone: Vec<&str> = ASKED_FOR
        .iter()
        .map(|(file, _)| *file)
        .filter(|listed| !stored.iter().any(|(file, asks)| file == listed && !asks))
        .collect();
    assert!(gone.is_empty(), "{gone:?}: not to be listed any more");
    // The words by which one is found are those the code uses.
    assert!(stored.len() > ASKED_FOR.len(), "{stored:?}");
    Ok(())
}

#[test]
fn a_record_that_is_stored_as_created_automatically_is_found() {
    for (code, is_one) in [
        (
            r#"data.insert("isCreatedAutomatically".to_string(), json!(true));"#,
            true,
        ),
        (
            "data.insert(\n    \"isCreatedAutomatically\".into(),\n    json!(true),\n);",
            true,
        ),
        (
            r#"json!({ "title": title, "isCreatedAutomatically": true })"#,
            true,
        ),
        (r#"json!({ "isCreatedAutomatically": false })"#, false),
        (
            r#"to_stored_boolean(alert.get("isCreatedAutomatically")) == Some(true)"#,
            false,
        ),
        (
            r#"COALESCE(i."isCreatedAutomatically", FALSE) = FALSE"#,
            false,
        ),
    ] {
        assert_eq!(stores_as_automatic(code), is_one, "{code}");
    }
}
