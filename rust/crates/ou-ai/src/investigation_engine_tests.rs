use chrono::Utc;

use super::{
    confidence_classification_messages, investigation_question, investigation_system_instructions,
    parse_confidence_classification_token,
};

#[test]
fn confidence_and_instruction_builders_cover_all_tokens_and_addenda() {
    let msgs = confidence_classification_messages("Root cause: nil dereference in handler.rs.");
    assert_eq!(msgs.len(), 2);
    assert!(msgs[1].content.contains("analysisMarkdown"));

    assert_eq!(
        parse_confidence_classification_token("CODE_FIX"),
        Some("CODE_FIX")
    );
    assert_eq!(
        parse_confidence_classification_token("NO_CODE_FIX"),
        Some("NO_CODE_FIX")
    );
    assert_eq!(
        parse_confidence_classification_token("INCONCLUSIVE"),
        Some("INCONCLUSIVE")
    );
    assert_eq!(parse_confidence_classification_token("garbage reply"), None);

    let now = Utc::now();
    let tools = vec!["query_logs".to_string()];
    let without_addendum =
        investigation_system_instructions(now, &tools, "Incident investigator", Some("   "));
    assert!(without_addendum.contains("Incident investigator"));

    let with_addendum = investigation_system_instructions(
        now,
        &tools,
        "Incident investigator",
        Some("Focus on checkout service."),
    );
    assert!(with_addendum.contains("Focus on checkout service."));

    let default_q = investigation_question(Some("  "), "Context: 500s on /pay");
    assert!(default_q.contains("Context: 500s on /pay"));
    let custom_q = investigation_question(Some("Why did /pay fail?"), "Context: 500s");
    assert!(custom_q.starts_with("Why did /pay fail?\n\nContext: 500s"));
}
