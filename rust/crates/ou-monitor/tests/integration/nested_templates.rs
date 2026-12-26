//! Loops in loops without end in the title, description or remediation notes of what a monitor
//! opens: followed as deep as one rendering expands blocks, and past that left as they are written,
//! not a step of the thread's stack for every level the text holds.

use ou_monitor::record_text::{
    render_markdown, render_title, storage_map, Json, MonitorIdentity, MAX_RECORD_TITLE_LENGTH,
};
use ou_testkit::on_a_server_thread;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How deep one rendering follows loops in loops.
const FOLLOWED: usize = 100;

/// `inner` within `levels` loops over the disks a server monitor reads.
fn in_loops(levels: usize, inner: &str) -> String {
    format!(
        "{}{inner}{}",
        "{{#each disks}}".repeat(levels),
        "{{/each}}".repeat(levels)
    )
}

/// What a template can place in a record: a check that found one disk.
fn placeable() -> Json {
    let mut map = storage_map(
        &MonitorIdentity {
            id: "11111111-1111-4111-8111-111111111111".to_owned(),
            name: Some("Database server".to_owned()),
            description: None,
            slug: None,
            monitor_type: "Server".to_owned(),
        },
        &json!({}),
        &[],
    );
    if let Json::Object(entries) = &mut map {
        entries.push(("disks".to_owned(), Json::from(&json!([{"path": "/data"}]))));
    }
    map
}

#[test]
fn a_description_of_loops_in_loops_without_end_is_not_followed() -> TestResult {
    let levels = 20_000;
    let text = on_a_server_thread(move || {
        render_markdown(Some(&in_loops(levels, "disk {{path}}")), &placeable()).text
    })?;
    assert!(
        text.contains("{{#each disks}}") && text.contains("disk /data"),
        "{} characters",
        text.len()
    );
    Ok(())
}

#[test]
fn a_title_of_loops_in_loops_without_end_is_cut_like_any_long_title() -> TestResult {
    let title =
        on_a_server_thread(|| render_title(&in_loops(20_000, "disk {{path}}"), &placeable()).text)?;
    assert!(
        title.chars().count() <= MAX_RECORD_TITLE_LENGTH,
        "{} characters",
        title.len()
    );
    Ok(())
}

#[test]
fn loops_are_followed_as_deep_as_one_rendering_expands_blocks() -> TestResult {
    let rendered = |levels: usize| {
        on_a_server_thread(move || {
            render_title(&in_loops(levels, "disk {{path}}"), &placeable()).text
        })
    };
    assert_eq!(rendered(FOLLOWED)?, "disk /data");
    assert_eq!(rendered(FOLLOWED + 1)?, in_loops(1, "disk /data"));
    Ok(())
}
