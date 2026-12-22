use std::collections::HashSet;

use super::{
    evaluate_tool_loop_data, ConversationToolSequenceRow, DetectionMode, ServiceTurnsRow,
    ToolCallObservation,
};

fn repeated_calls(tool: &str, count: usize, sig: Option<&str>) -> Vec<ToolCallObservation> {
    (0..count)
        .map(|i| ToolCallObservation {
            tool_name: tool.to_string(),
            signature_hash: sig.map(str::to_string),
            has_arguments: sig.is_some(),
            start_time_unix_nano: (i as f64 + 1.0) * 1_000_000.0,
        })
        .collect()
}

#[test]
fn evaluate_tool_loop_data_ranks_tools_merges_turns_and_handles_tiebreakers() {
    // Two conversations in same scope triggering multiple looped tools with tied counts -> exercises tool sort tiebreakers.
    let conv_rows = vec![
        ConversationToolSequenceRow {
            service_id: "svc-1".to_string(),
            conversation_key: "c1".to_string(),
            agent_name: "triage".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            sample_trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            calls: [
                repeated_calls("z_tool", 5, Some("h1")),
                repeated_calls("a_tool", 5, Some("h2")),
            ]
            .concat(),
        },
        ConversationToolSequenceRow {
            service_id: "svc-1".to_string(),
            conversation_key: "".to_string(),
            agent_name: "triage".to_string(),
            model: "".to_string(),
            provider: "".to_string(),
            sample_trace_id: "".to_string(),
            calls: repeated_calls("a_tool", 7, Some("h3")),
        },
        ConversationToolSequenceRow {
            service_id: "svc-restricted".to_string(),
            conversation_key: "c3".to_string(),
            agent_name: "triage".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            sample_trace_id: String::new(),
            calls: repeated_calls("b_tool", 6, None),
        },
    ];

    let turns_rows = vec![
        ServiceTurnsRow {
            service_id: "svc-1".to_string(),
            agent_name: "triage".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            recent_conversation_count: 50,
            recent_avg_turns: 14.0,
            recent_max_turns: 25,
            baseline_conversation_count: 50,
            baseline_avg_turns: 3.0,
            sample_trace_id: "fedcba9876543210fedcba9876543210".to_string(),
        },
        ServiceTurnsRow {
            service_id: "svc-2".to_string(),
            agent_name: "planner".to_string(),
            model: "claude".to_string(),
            provider: "anthropic".to_string(),
            recent_conversation_count: 40,
            recent_avg_turns: 12.0,
            recent_max_turns: 20,
            baseline_conversation_count: 40,
            baseline_avg_turns: 2.5,
            sample_trace_id: "11111111111111111111111111111111".to_string(),
        },
    ];

    let restricted: HashSet<String> = ["svc-restricted".to_string()].into_iter().collect();
    let findings = evaluate_tool_loop_data(&conv_rows, &turns_rows, &restricted, 1.0);
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0].service_id, "svc-1");
    assert_eq!(findings[0].detection_mode, DetectionMode::Both);
    assert_eq!(
        findings[0]
            .primary_tool
            .as_ref()
            .map(|t| t.tool_name.as_str()),
        Some("a_tool")
    );
    assert_eq!(findings[1].service_id, "svc-2");
    assert_eq!(findings[1].detection_mode, DetectionMode::TurnsSpike);
}

#[test]
fn evaluate_tool_loop_data_sorts_equal_severity_findings_by_conversations_repeats_multiplier_and_fingerprint(
) {
    // Three equal-severity RepeatedToolCall findings with identical conversations & repeats -> fingerprint tiebreak!
    let conv_rows = vec![
        ConversationToolSequenceRow {
            service_id: "svc-z".to_string(),
            conversation_key: "c1".to_string(),
            agent_name: "bot".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            sample_trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            calls: repeated_calls("search", 5, Some("h1")),
        },
        ConversationToolSequenceRow {
            service_id: "svc-a".to_string(),
            conversation_key: "c2".to_string(),
            agent_name: "bot".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            sample_trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            calls: repeated_calls("search", 5, Some("h1")),
        },
        ConversationToolSequenceRow {
            service_id: "svc-m".to_string(),
            conversation_key: "c3".to_string(),
            agent_name: "bot".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            sample_trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            calls: repeated_calls("search", 9, Some("h1")),
        },
    ];
    let findings = evaluate_tool_loop_data(&conv_rows, &[], &HashSet::new(), 1.0);
    assert_eq!(findings.len(), 3);
    // svc-m has 9 repeats vs 5 repeats
    assert_eq!(findings[0].service_id, "svc-m");
    assert_eq!(findings[1].service_id, "svc-a");
    assert_eq!(findings[2].service_id, "svc-z");
}
