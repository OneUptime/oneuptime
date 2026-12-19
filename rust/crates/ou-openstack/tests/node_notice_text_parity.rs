//! What a project's notice says, beside what Node's own code wrote: `tests/fixtures/
//! node_notice_text.json.gz` was written by Node's `OpenStackProjectNoticeText.ts`
//! (`writeOpenStackProjectNotice`), at `9d77202ce4e`, over seeded random facts: each event, with
//! names that try to be Markdown, links, chat mentions and control characters, long ones, names
//! that are numbers, zones and regions or neither, and times in every form a delivery's facts
//! may hold.

mod common;

use common::{fixture, TestResult};
use ou_openstack::notice_text::write_notice;
use serde_json::{json, Value};

const NODE: &[u8] = include_bytes!("fixtures/node_notice_text.json.gz");

#[test]
fn a_notice_says_what_node_wrote() -> TestResult {
    let node = fixture(NODE)?;
    let cases = node["cases"].as_array().cloned().unwrap_or_default();
    assert!(
        cases.len() >= 1_000,
        "the fixture holds {} notices",
        cases.len()
    );
    let mut wrong = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let message = write_notice(&case["facts"]);
        let ours = json!({
            "subject": message.subject,
            "markdown": message.markdown,
            "webhook": message.webhook,
        });
        if ours != case["output"] {
            wrong.push(format!(
                "case {index}: {}\n  ours: {ours}\n  node: {}",
                case["facts"], case["output"]
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} notices differ:\n{}",
        wrong.len(),
        cases.len(),
        wrong.iter().take(5).cloned().collect::<Vec<_>>().join("\n")
    );
    Ok(())
}

#[test]
fn the_fixture_holds_every_event_and_the_odd_names() -> TestResult {
    let node = fixture(NODE)?;
    let cases = node["cases"].as_array().cloned().unwrap_or_default();
    for event in [
        "Incident Opened",
        "Incident Resolved",
        "Maintenance Planned",
        "Maintenance Ended",
    ] {
        assert!(
            cases.iter().any(|case| case["facts"]["event"] == event),
            "no {event}"
        );
    }
    let names: Vec<&Value> = cases
        .iter()
        .map(|case| &case["facts"]["projectName"])
        .collect();
    assert!(names.iter().any(|name| name.is_number()));
    assert!(names.iter().any(|name| name
        .as_str()
        .is_some_and(|name| name.encode_utf16().count() > 80)));
    assert!(cases
        .iter()
        .any(|case| case["output"]["webhook"]["window"].is_object()));
    assert!(cases
        .iter()
        .any(|case| case["output"]["webhook"].get("occurredAt").is_none()));
    Ok(())
}
