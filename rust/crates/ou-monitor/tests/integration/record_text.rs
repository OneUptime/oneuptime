//! Titles, descriptions and remediation notes written from a criteria's
//! templates and a probe's check, pinned to what Node writes
//! (`fixtures/node_record_text.json`: `MonitorRecordText.render` and
//! `MonitorTemplateUtil.processMarkdownTemplateString` run on each).

use ou_monitor::record_text::{
    kept_title, render_markdown, render_text, render_title, storage_map, Json, MonitorIdentity,
    MAX_RECORD_TITLE_LENGTH,
};
use serde_json::Value;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_TEXT: &str = include_str!("../fixtures/node_record_text.json");

fn identity(fixture: &Value, run: &Value) -> MonitorIdentity {
    let text = |key: &str| run["monitor"][key].as_str().map(str::to_string);
    MonitorIdentity {
        id: fixture["monitorId"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        name: text("name"),
        description: text("description"),
        slug: text("slug"),
        monitor_type: run["type"].as_str().unwrap_or_default().to_string(),
    }
}

/// A text that names both bodies there are.
const BODIES: &str = "{{responseBody}} {{requestBody}}";

#[test]
fn titles_read_the_check_as_node_reads_it() -> TestResult {
    let fixture: Value = serde_json::from_str(NODE_TEXT)?;
    let mut compared = 0;
    for run in fixture["runs"].as_array().ok_or("runs")? {
        let map = storage_map(&identity(&fixture, run), &run["check"], &[BODIES]);
        for case in run["titles"].as_array().ok_or("titles")? {
            let template = case["template"].as_str().ok_or("a template")?;
            let node = case["title"].as_str().ok_or("a title")?;
            let rendered = render_title(template, &map);
            let label = format!("{} {template:?}", run["type"]);
            assert!(!rendered.as_written, "{label}");
            if template == "{{responseHeaders}}" && rendered.text != node {
                // The headers reach the job through PostgreSQL's jsonb, which
                // keeps no key order: the same object, in another order.
                let ours: Value = serde_json::from_str(&rendered.text)?;
                let nodes: Value = serde_json::from_str(node)?;
                assert_eq!(ours, nodes, "{label}");
            } else {
                assert_eq!(rendered.text, node, "{label}");
            }
            compared += 1;
        }
    }
    assert!(compared > 400, "{compared}");
    Ok(())
}

#[test]
fn descriptions_read_the_check_as_node_reads_them() -> TestResult {
    let fixture: Value = serde_json::from_str(NODE_TEXT)?;
    for run in fixture["runs"].as_array().ok_or("runs")? {
        let map = storage_map(&identity(&fixture, run), &run["check"], &[BODIES]);
        for case in run["descriptions"].as_array().ok_or("descriptions")? {
            let template = case["template"].as_str().ok_or("a template")?;
            let node = case["description"].as_str().ok_or("a description")?;
            assert_eq!(case["notes"], case["description"]);
            let rendered = render_markdown(Some(template), &map);
            let label = format!("{} {template:?}", run["type"]);
            assert!(!rendered.as_written, "{label}");
            assert_eq!(rendered.text, node, "{label}");
        }
    }
    let map = Json::Object(Vec::new());
    let none = render_markdown(None, &map);
    assert_eq!((none.text.as_str(), none.as_written), ("", false));
    let looped = render_markdown(Some("{{#each list}}x{{/each}}"), &map);
    assert!(!looped.as_written);
    assert_eq!(looped.text, "");
    assert_eq!(render_text(None, &map).text, "");
    Ok(())
}

#[test]
fn long_titles_are_cut_as_node_cuts_them() -> TestResult {
    let fixture: Value = serde_json::from_str(NODE_TEXT)?;
    let title = fixture["longTitle"]["title"].as_str().ok_or("a title")?;
    let kept = fixture["longTitle"]["kept"]
        .as_str()
        .ok_or("a kept title")?;
    assert_eq!(kept_title(title), kept);
    assert_eq!(kept.encode_utf16().count(), MAX_RECORD_TITLE_LENGTH);
    // Never between the halves of a pair of UTF-16 units.
    let pair = &fixture["pairTitle"];
    assert_eq!(
        kept_title(pair["title"].as_str().ok_or("a title")?),
        pair["kept"].as_str().ok_or("a kept title")?
    );
    let longest = "y".repeat(MAX_RECORD_TITLE_LENGTH);
    assert_eq!(kept_title(&longest), longest);
    let cut = kept_title(&"z".repeat(MAX_RECORD_TITLE_LENGTH + 1));
    assert!(cut.ends_with("zz..."));
    assert_eq!(cut.len(), MAX_RECORD_TITLE_LENGTH);
    assert!(format!("{:?}", render_title("t", &Json::Null)).contains("as_written"));
    assert!(format!("{:?}", identity(&fixture, &fixture["runs"][0])).contains("Shop"));
    Ok(())
}

/// Loops in loops read a check's values where they are and make no copies of them.
#[cfg(target_os = "linux")]
#[test]
fn loops_in_loops_copy_no_values() -> TestResult {
    let monitor = MonitorIdentity {
        monitor_type: "API".to_string(),
        ..MonitorIdentity::default()
    };
    let body = serde_json::json!({
        "rows": [{"name": "disk"}],
        "log": "x".repeat(4 * 1024 * 1024),
    });
    let map = storage_map(
        &monitor,
        &serde_json::json!({ "responseBody": body.to_string() }),
        &[BODIES],
    );
    let template = format!(
        "{}{{{{name}}}}{}",
        "{{#each responseBody.rows}}".repeat(90),
        "{{/each}}".repeat(90)
    );
    let before = ou_testkit::most_memory_kb()?;
    assert_eq!(render_text(Some(&template), &map).text, "disk");
    let grown = ou_testkit::most_memory_kb()? - before;
    assert!(grown < 50_000, "{grown} kB");
    Ok(())
}
