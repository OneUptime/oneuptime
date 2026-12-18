//! The port says what Node's output redactors said of every text their tests fed them
//! (fixtures written by Scripts/RustCodegen/GenerateOutputRedactionFixtures.js).

use ou_command_redaction::{redact_kubectl_output, redact_resource_command_output_with_count};
use ou_resource_policy::AiResourceType;
use serde::Deserialize;

#[derive(Deserialize)]
struct KubectlCase {
    text: String,
    out: String,
    count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceCase {
    resource_type: String,
    program: String,
    text: String,
    out: String,
    count: usize,
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture<T: serde::de::DeserializeOwned>(
    name: &str,
) -> Result<Vec<T>, Box<dyn std::error::Error>> {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).map_err(|err| format!("{path}: {err}"))?;
    Ok(serde_json::from_str(&text).map_err(|err| format!("{path}: {err}"))?)
}

fn report(name: &str, total: usize, mismatches: &[String]) {
    assert!(
        mismatches.is_empty(),
        "{name}: {} of {total} cases differ from Node. First ones:\n{}",
        mismatches.len(),
        mismatches
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n---\n")
    );
}

#[test]
fn kubectl_output_is_redacted_as_node_redacted_it() -> TestResult {
    let cases: Vec<KubectlCase> = fixture("kubectl")?;
    let mut mismatches = Vec::new();
    for case in &cases {
        let got = redact_kubectl_output(&case.text);
        if got.text != case.out || got.redaction_count != case.count {
            mismatches.push(format!(
                "input: {:?}\nnode:  {:?} ({})\nrust:  {:?} ({})",
                case.text, case.out, case.count, got.text, got.redaction_count
            ));
        }
    }
    report("kubectl", cases.len(), &mismatches);
    Ok(())
}

#[test]
fn resource_command_output_is_redacted_as_node_redacted_it() -> TestResult {
    let cases: Vec<ResourceCase> = fixture("resource")?;
    let mut mismatches = Vec::new();
    for case in &cases {
        let Some(resource_type) = AiResourceType::parse(&case.resource_type) else {
            mismatches.push(format!("unknown resource type {}", case.resource_type));
            continue;
        };
        let got =
            redact_resource_command_output_with_count(resource_type, &case.program, &case.text);
        if got.text != case.out || got.redaction_count != case.count {
            mismatches.push(format!(
                "{} {}\ninput: {:?}\nnode:  {:?} ({})\nrust:  {:?} ({})",
                case.resource_type,
                case.program,
                case.text,
                case.out,
                case.count,
                got.text,
                got.redaction_count
            ));
        }
    }
    report("resource", cases.len(), &mismatches);
    Ok(())
}
