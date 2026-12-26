//! The cloud catalog is Node's, entry for entry, and its helpers say what Node's said.
//!
//! `fixtures/cloud_catalog.json` was written by the TypeScript catalog itself
//! (`node Scripts/RustCodegen/GenerateResourcePolicyFixtures.js`): every kind of resource, every
//! operation with what a verdict never shows (the permissions each change needs, where it runs,
//! its flags' defaults, its undo), the command that undoes each change the fixtures name with
//! each value it may have replaced, and the first lines an agent's output carries.

use ou_resource_policy::cloud_catalog::{
    format_cloud_dry_run_verdict, format_cloud_replaced_value, format_cloud_write_path,
    get_cloud_undo_command, parse_cloud_command, read_cloud_dry_run_verdict,
    read_cloud_replaced_value, read_cloud_write_path, without_cloud_dry_run_verdict,
    without_cloud_write_path, CloudDryRunVerdict, CloudOperationRunsOn, CloudOperationSpec,
    CloudParamKind, CloudProvider, CloudUndoResult, CloudWritePath, CloudWritePathProblem,
    CloudWritePathState, CLOUD_DRY_RUN_OPERATION, CLOUD_OPERATIONS, CLOUD_RESOURCE_KINDS,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("fixtures/cloud_catalog.json"))
}

fn provider_of(key: &str) -> Option<CloudProvider> {
    CloudProvider::ALL
        .into_iter()
        .find(|provider| provider.key() == key)
}

/// An operation as the TypeScript catalog writes it (`JSON.stringify` leaves out what is
/// `undefined`).
fn operation_json(operation: &CloudOperationSpec) -> Value {
    let kinds: Vec<Value> = operation
        .kinds
        .iter()
        .map(|kind| {
            json!({
                "provider": kind.provider.key(),
                "kind": kind.kind,
                "tier": kind.tier.as_str(),
                "requiresHuman": kind.requires_human,
                "apiCall": kind.api_call,
                "permissions": kind.permissions,
            })
        })
        .collect();
    let flags: Vec<Value> = operation
        .flags
        .iter()
        .map(|flag| {
            let mut value = json!({
                "name": flag.name,
                "kind": match flag.kind {
                    CloudParamKind::Integer => "Integer",
                    CloudParamKind::Version => "Version",
                    CloudParamKind::SlotName => "SlotName",
                    CloudParamKind::Limit => "Limit",
                    CloudParamKind::SearchText => "SearchText",
                },
                "valueLabel": flag.value_label,
                "description": flag.description,
                "required": flag.required,
            });
            if let Some(object) = value.as_object_mut() {
                if let Some(minimum) = flag.minimum {
                    object.insert("minimum".into(), json!(minimum));
                }
                if let Some(maximum) = flag.maximum {
                    object.insert("maximum".into(), json!(maximum));
                }
                if let Some(default) = flag.default_value {
                    object.insert("defaultValue".into(), json!(default));
                }
                if let Some(kinds) = flag.kinds {
                    object.insert("kinds".into(), json!(kinds));
                }
            }
            value
        })
        .collect();
    json!({
        "name": operation.name,
        "aliases": operation.aliases,
        "runsOn": match operation.runs_on {
            CloudOperationRunsOn::Server => "server",
            CloudOperationRunsOn::Agent => "agent",
        },
        "summary": operation.summary,
        "takesResource": operation.takes_resource,
        "kinds": kinds,
        "flags": flags,
        "undo": operation.undo.map(|undo| json!({
            "operation": undo.operation,
            "valueFlag": undo.value_flag,
            "valueKey": undo.value_key,
            "keepFlags": undo.keep_flags,
        })),
        "undoNote": operation.undo_note,
    })
}

/// A flag's description, its keys in the order the TypeScript object literal wrote them, does
/// not matter to a JSON comparison: `Value` compares objects by key.
#[test]
fn the_catalog_is_nodes_entry_for_entry() -> TestResult {
    let fixture = fixture()?;
    let kinds: Vec<Value> = CLOUD_RESOURCE_KINDS
        .iter()
        .map(|kind| {
            json!({
                "provider": kind.provider.key(),
                "kind": kind.kind,
                "displayName": kind.display_name,
            })
        })
        .collect();
    assert_eq!(Value::Array(kinds), fixture["kinds"]);
    let mut operations: Vec<Value> = CLOUD_OPERATIONS.iter().map(operation_json).collect();
    operations.push(operation_json(&CLOUD_DRY_RUN_OPERATION));
    let expected = fixture["operations"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(operations.len(), expected.len());
    for (rust, node) in operations.iter().zip(&expected) {
        assert_eq!(rust, node, "operation {}", node["name"]);
    }
    Ok(())
}

#[test]
fn a_change_is_undone_as_node_undid_it() -> TestResult {
    let fixture = fixture()?;
    let undos = fixture["undos"].as_array().cloned().unwrap_or_default();
    assert!(undos.len() > 1000, "only {} undos", undos.len());
    let mut mismatches = Vec::new();
    for case in &undos {
        let provider = provider_of(case["provider"].as_str().unwrap_or_default())
            .ok_or("a case names no cloud")?;
        let argv: Vec<String> = serde_json::from_value(case["argv"].clone())?;
        let replaced: BTreeMap<String, String> = serde_json::from_value(case["replaced"].clone())?;
        let command = parse_cloud_command(provider, &argv)?;
        let rust = match get_cloud_undo_command(&command, &replaced) {
            CloudUndoResult::Command(argv) => json!({"kind": "command", "argv": argv}),
            CloudUndoResult::Nothing(reason) => json!({"kind": "nothing", "reason": reason}),
            CloudUndoResult::Unknown(reason) => json!({"kind": "unknown", "reason": reason}),
        };
        if rust != case["undo"] {
            mismatches.push(format!(
                "{argv:?} {replaced:?}\n    node {}\n    rust {rust}",
                case["undo"]
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} undos differ from Node's:\n{}",
        mismatches.len(),
        undos.len(),
        mismatches
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(())
}

#[test]
fn an_agents_first_lines_read_as_nodes() -> TestResult {
    let fixture = fixture()?;
    for case in fixture["replacedValueLines"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let values: BTreeMap<String, String> = serde_json::from_value(case["values"].clone())?;
        assert_eq!(
            format_cloud_replaced_value(&values),
            case["line"].as_str().unwrap_or_default(),
            "{values:?}"
        );
    }
    for case in fixture["writePathLines"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let state = match case["writePath"]["state"].as_str() {
            Some("usable") => CloudWritePathState::Usable,
            Some("unset") => CloudWritePathState::Unset,
            _ => CloudWritePathState::Unusable,
        };
        let problem = match case["writePath"]["problem"].as_str() {
            Some("cannot-sign-in") => Some(CloudWritePathProblem::CannotSignIn),
            Some("unreadable-setting") => Some(CloudWritePathProblem::UnreadableSetting),
            Some("another-account") => Some(CloudWritePathProblem::AnotherAccount),
            _ => None,
        };
        assert_eq!(
            format_cloud_write_path(CloudWritePath { state, problem }),
            case["line"].as_str().unwrap_or_default()
        );
    }
    for case in fixture["dryRunLines"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let verdict = if case["verdict"] == "would-run" {
            CloudDryRunVerdict::WouldRun
        } else {
            CloudDryRunVerdict::WouldBeRefused
        };
        assert_eq!(
            format_cloud_dry_run_verdict(verdict),
            case["line"].as_str().unwrap_or_default()
        );
    }
    Ok(())
}

/// What `cloud whoami` says of the agent's changes reads back as it was written (#18544): from the
/// first line only, which a person is not shown.
#[test]
fn the_write_path_of_an_agent_is_read_back_and_not_shown() {
    let rest = "Cloud: AWS\noneuptime-write-path: {\"state\":\"unusable\",\"problem\":\"another-account\"}";
    let unusable = [
        CloudWritePathProblem::CannotSignIn,
        CloudWritePathProblem::UnreadableSetting,
        CloudWritePathProblem::AnotherAccount,
    ]
    .map(|problem| (CloudWritePathState::Unusable, Some(problem)));
    for (state, problem) in [
        (CloudWritePathState::Usable, None),
        (CloudWritePathState::Unset, None),
    ]
    .into_iter()
    .chain(unusable)
    {
        let path = CloudWritePath { state, problem };
        let line = format_cloud_write_path(path);
        let output = format!("{line}\n{rest}");
        assert_eq!(read_cloud_write_path(&output), Some(path));
        assert_eq!(read_cloud_write_path(&line), Some(path));
        assert_eq!(without_cloud_write_path(&output), rest);
        assert_eq!(without_cloud_write_path(&line), "");
    }

    // An older agent's output, another command's, and lines that say nothing it knows.
    let too_long = format!(
        "oneuptime-write-path: {{\"state\":\"usable\",\"x\":\"{}\"}}",
        "a".repeat(3000)
    );
    for output in [
        rest,
        "",
        "oneuptime-dry-run: {\"verdict\":\"would-run\"}",
        "oneuptime-write-path: nope\nCloud: AWS",
        "oneuptime-write-path: [\"usable\"]",
        "oneuptime-write-path: {\"state\":\"fine\"}",
        "oneuptime-write-path: {\"problem\":\"cannot-sign-in\"}",
        "oneuptime-write-path: {\"state\":\"unusable\"}",
        "oneuptime-write-path: {\"state\":\"unusable\",\"problem\":\"gremlins\"}",
        &too_long,
    ] {
        assert_eq!(read_cloud_write_path(output), None, "{output}");
    }
    assert_eq!(without_cloud_write_path(rest), rest);
}

/// What an agent's first lines say reads back as Node's `readCloudReplacedValue`,
/// `readCloudDryRunVerdict` and `withoutCloudDryRunVerdict` read it: the first line only, its
/// known keys whose values have their pattern, and nothing from a line that is not one.
#[test]
fn an_agents_first_lines_are_read_back_as_node_read_them() -> TestResult {
    let fixture = fixture()?;
    for case in fixture["replacedValueLines"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let values: BTreeMap<String, String> = serde_json::from_value(case["values"].clone())?;
        let line = case["line"].as_str().unwrap_or_default();
        let read = read_cloud_replaced_value(&format!("{line}\nscaled ecs-service web"));
        let written = read_cloud_replaced_value(&format_cloud_replaced_value(&read));
        assert_eq!(read, written, "{values:?}");
        assert!(read
            .iter()
            .all(|(key, value)| values.get(key) == Some(value)));
    }
    let replaced = |output: &str| read_cloud_replaced_value(output);
    assert_eq!(
        replaced(
            "oneuptime-replaced-value: {\"count\":\"2\",\"state\":\"Up\",\"colour\":\"red\"}\nmore"
        ),
        BTreeMap::from([("count".to_string(), "2".to_string())])
    );
    assert!(replaced("scaled\noneuptime-replaced-value: {\"count\":\"2\"}").is_empty());
    assert!(replaced("oneuptime-replaced-value: {\"count\":2}").is_empty());
    assert!(replaced("oneuptime-replaced-value: not json").is_empty());
    assert!(replaced(&format!(
        "oneuptime-replaced-value: {{\"count\":\"2\",\"x\":\"{}\"}}",
        "y".repeat(2048)
    ))
    .is_empty());

    let would_run = format!(
        "{}\noneuptime-replaced-value: {{\"count\":\"2\"}}\nDry run: nothing was changed.",
        format_cloud_dry_run_verdict(CloudDryRunVerdict::WouldRun)
    );
    assert_eq!(
        read_cloud_dry_run_verdict(&would_run),
        Some(CloudDryRunVerdict::WouldRun)
    );
    assert_eq!(
        without_cloud_dry_run_verdict(&would_run),
        "oneuptime-replaced-value: {\"count\":\"2\"}\nDry run: nothing was changed."
    );
    let refused = format_cloud_dry_run_verdict(CloudDryRunVerdict::WouldBeRefused);
    assert_eq!(
        read_cloud_dry_run_verdict(&format!("{refused}  \nwhy")),
        Some(CloudDryRunVerdict::WouldBeRefused)
    );
    assert_eq!(without_cloud_dry_run_verdict(&refused), "");
    assert_eq!(
        read_cloud_dry_run_verdict("oneuptime-dry-run: {\"verdict\":\"maybe\"}"),
        None
    );
    assert_eq!(read_cloud_dry_run_verdict("scaled ecs-service web"), None);
    assert_eq!(without_cloud_dry_run_verdict("scaled"), "scaled");
    Ok(())
}
