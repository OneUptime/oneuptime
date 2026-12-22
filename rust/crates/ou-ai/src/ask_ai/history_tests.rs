use serde_json::json;

use super::{replay, shown_summary, StoredMessage, MAX_SHOWN_SUMMARY_CHARS};

#[test]
fn shown_summary_prefers_widgets_falls_back_to_actions_and_truncates() {
    let widgets = vec![
        json!({"title": "Latency Chart"}),
        json!({"title": ""}),
        json!({"title": "Error Rate"}),
    ];
    let actions = vec![json!({"title": "Create Monitor"})];
    assert_eq!(
        shown_summary(&widgets, &actions),
        "Latency Chart, Error Rate"
    );
    assert_eq!(shown_summary(&[], &actions), "Create Monitor");
    assert_eq!(shown_summary(&[], &[json!({"other": 1})]), "");

    let long_title = "w".repeat(MAX_SHOWN_SUMMARY_CHARS + 40);
    let truncated = shown_summary(&[json!({"title": long_title})], &[]);
    assert!(truncated.ends_with('…'));
    assert!(truncated.len() < MAX_SHOWN_SUMMARY_CHARS + 10);
}

#[test]
fn replay_handles_empty_prose_with_widgets_actions_or_nothing(
) -> Result<(), Box<dyn std::error::Error>> {
    let empty_msg = StoredMessage {
        role: "Assistant".to_string(),
        content: Some("   [C1]   ".to_string()),
        status: "Completed".to_string(),
        ..StoredMessage::default()
    };
    assert!(replay(&empty_msg).is_none());

    let widget_only = StoredMessage {
        role: "Assistant".to_string(),
        content: Some(String::new()),
        status: "Completed".to_string(),
        widgets: vec![json!({"title": "Service Topology"})],
        ..StoredMessage::default()
    };
    let replayed = replay(&widget_only).ok_or("expected widget-only replay")?;
    assert!(!replayed.is_user);
    assert!(replayed
        .content
        .contains("[Showed the user: Service Topology]"));

    let action_with_citation = StoredMessage {
        role: "Assistant".to_string(),
        content: Some("<think>internal</think>".to_string()),
        status: "Completed".to_string(),
        tool_actions: vec![json!({"title": "Restart Service"})],
        citations: vec![json!({"toolName": "query_logs", "summary": "3 errors"})],
        ..StoredMessage::default()
    };
    let replayed = replay(&action_with_citation).ok_or("expected action replay")?;
    assert!(replayed
        .content
        .contains("[Showed the user: Restart Service]"));
    Ok(())
}
