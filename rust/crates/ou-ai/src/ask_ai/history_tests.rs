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

#[test]
fn an_answer_says_what_became_of_the_test_page_sent_from_it() {
    let answer = |status: &str, content: &str, shown: &str| {
        replay(&StoredMessage {
            role: "Assistant".to_string(),
            content: Some(content.to_string()),
            status: status.to_string(),
            widgets: vec![json!({ "title": shown })],
            citations: vec![json!({ "id": "C1", "toolName": "query_logs", "rowCount": 3 })],
            test_page_note: Some("[A test page was sent.]".to_string()),
            ..StoredMessage::default()
        })
        .map(|replayed| replayed.content)
        .unwrap_or_default()
    };
    // Last, after what the answer said or showed and what it rests on.
    let written = answer("Completed", "Ann is told now.", "");
    assert!(written.starts_with("Ann is told now.\n\n"), "{written}");
    let shown = answer("Completed", "", "Website");
    assert!(
        shown.starts_with("[Showed the user: Website]\n\n"),
        "{shown}"
    );
    let stopped = answer("Cancelled", "Stopped by user.", "");
    assert!(stopped.starts_with("[The user stopped"), "{stopped}");
    for replayed in [written, shown, stopped] {
        assert!(replayed.contains("query_logs"), "{replayed}");
        assert!(
            replayed.ends_with("\n\n[A test page was sent.]"),
            "{replayed}"
        );
    }
    // An answer that failed is not shown at all.
    assert_eq!(answer("Error", "Ann is told now.", ""), "");
}
