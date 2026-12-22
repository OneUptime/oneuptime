use chrono::Utc;

use super::super::trace_insight::TraceInsightErrorEvidence;
use super::{
    build_log_fix_evidence_note, build_log_fix_request_message, describe_log_problem,
    log_fix_request_title, log_insight_stack_trace, log_insight_window, LogCodeLocation,
    LogInsightEvidence, LogInsightKind, LogLoggingGap,
};

#[test]
fn log_insight_text_builders_cover_error_noisy_silent_failure_and_no_trace_context() {
    let win = log_insight_window(Utc::now());

    // 1. Noisy log
    let mut noisy = LogInsightEvidence::new("svc-1", LogInsightKind::Noisy, win, 50_000.0);
    noisy.pattern = Some("Health check succeeded for <id>".to_string());
    noisy.pattern_count = Some(35_000.0);
    noisy.pattern_percent = Some(70.0);
    noisy.sampled_log_count = Some(10_000.0);
    noisy.severities = Some(vec!["Information".to_string(), "Debug".to_string()]);
    noisy.error_log_count = Some(10.0);
    noisy.code_locations = Some(vec![LogCodeLocation {
        file_path: "src/health.rs".to_string(),
        function_name: Some("check".to_string()),
        line_number: Some(42),
    }]);

    let noisy_desc = describe_log_problem(&noisy);
    assert!(noisy_desc.contains("Health check succeeded"));
    assert!(noisy_desc.contains("70%"));
    assert_eq!(
        log_fix_request_title(&noisy, "api"),
        "Log \"Health check succeeded for <id>\" less in api"
    );
    let noisy_msg = build_log_fix_request_message(&noisy, "api", true);
    assert!(noisy_msg.contains("Make it log less"));
    assert!(noisy_msg.contains("library, a framework"));
    let noisy_note = build_log_fix_evidence_note(&noisy);
    assert!(noisy_note.contains("Lines of this message (estimated):"));
    assert!(noisy_note.contains("Share of the lines read:"));
    assert!(noisy_note.contains("Code: src/health.rs:42 (check)"));

    // 2. Silent failures with error & stack trace
    let mut silent = LogInsightEvidence::new("svc-1", LogInsightKind::MissingLogging, win, 2_000.0);
    silent.gap = Some(LogLoggingGap::SilentFailures);
    silent.operation_name = Some("POST /checkout".to_string());
    silent.operation_span_count = Some(500.0);
    silent.failed_span_count = Some(120.0);
    silent.failed_sample_size = Some(20.0);
    silent.sample_trace_id = Some("0123456789abcdef0123456789abcdef".to_string());
    silent.error = Some(TraceInsightErrorEvidence {
        exception_type: Some("PaymentError".to_string()),
        exception_message: Some("card declined".to_string()),
        stack_trace: Some("    at charge (src/pay.rs:88)".to_string()),
        status_message: Some("Internal".to_string()),
        status_code: Some("500".to_string()),
        sample_matches: 15,
        sample_size: 20,
    });
    silent.code_locations = Some(vec![LogCodeLocation {
        file_path: "src/checkout.rs".to_string(),
        function_name: None,
        line_number: None,
    }]);

    let silent_desc = describe_log_problem(&silent);
    assert!(silent_desc.contains("POST /checkout"));
    assert!(silent_desc.contains("The failed spans recorded:"));
    assert!(log_fix_request_title(&silent, "billing").contains("POST /checkout"));
    let silent_msg = build_log_fix_request_message(&silent, "billing", true);
    assert!(silent_msg.contains("log the failure"));
    assert!(silent_msg.contains("gateway, a proxy"));
    let silent_note = build_log_fix_evidence_note(&silent);
    assert!(silent_note.contains("Requests to the operation:"));
    assert!(silent_note.contains("Most recent failed requests read"));
    assert!(silent_note.contains("Stack trace:"));
    assert!(silent_note.contains("at charge"));
    let st = log_insight_stack_trace(&silent);
    assert!(st
        .as_deref()
        .is_some_and(|s| s.contains("src/checkout.rs:1") && s.contains("at charge")));

    // 3. No trace context (with non-zero traced logs and zero traced logs)
    let mut no_trace =
        LogInsightEvidence::new("svc-1", LogInsightKind::MissingLogging, win, 5_000.0);
    no_trace.gap = Some(LogLoggingGap::NoTraceContext);
    no_trace.traced_log_count = Some(10.0);
    no_trace.service_span_count = Some(1_000.0);
    let partial_desc = describe_log_problem(&no_trace);
    assert!(partial_desc.contains("only 10 of its logs"));
    let partial_note = build_log_fix_evidence_note(&no_trace);
    assert!(partial_note.contains("Logs with a trace id: 10"));
    assert!(partial_note.contains("Spans of the service: 1,000"));
    let no_trace_msg = build_log_fix_request_message(&no_trace, "", true);
    assert!(no_trace_msg.contains("collector or an agent"));

    no_trace.traced_log_count = Some(0.0);
    assert!(describe_log_problem(&no_trace).contains("none of its logs carried a trace id"));
    assert!(log_insight_stack_trace(&no_trace).is_none());
}
