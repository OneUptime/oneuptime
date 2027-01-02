use std::collections::BTreeMap;

use chrono::Utc;
use ou_runtime::testing::OtherWork;
use ou_telemetry::exception::{
    collapse_long_digit_runs, compute_occurrence_fingerprints, derive_project_fingerprint_key,
    extract_exception_from_log, extract_exceptions_from_span,
    extract_exceptions_with_fingerprints_from_span, fold_separated_numbers_v3,
    fold_separated_numbers_v4, grouping_key_v2, grouping_keys, grouping_text, grouping_text_v1,
    is_changed_only_where_folded, is_non_actionable_error_class, is_reported_exception_event,
    keyed_fingerprint_of_text, keyed_fingerprint_v1, normalize_exception_text,
    normalize_frame_function, normalize_frame_module, parse_stack_trace,
    read_deployment_environment, read_resource_release, sha256_hex, ExceptionContent,
    ExceptionGroupingBasis,
};
use ou_telemetry::otlp_codec::{
    decode_traces_json, log_record_to_row, span_to_row, AnyValue, KeyValue, LogItemV3,
    OtlpLogRecord, RowMaterializeContext, ScalarEntityKeys, SentAttributes, SpanItemV3,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn sanitizer_and_v3_v4_folding_normalize_dynamic_values() {
    assert_eq!(normalize_exception_text(""), "");
    assert_eq!(fold_separated_numbers_v3(""), "");
    assert_eq!(fold_separated_numbers_v4(""), "");

    let msg = "User alice@example.com from 192.168.1.42 (fe80::1) failed on 550e8400-e29b-41d4-a716-446655440000 at 2026-04-01T12:34:56Z with PID: 1234 TID: 5678 id=99999999 /users/deadbeef1234 0x7fff1234";
    let norm = normalize_exception_text(msg);
    assert!(norm.contains("<EMAIL>"));
    assert!(norm.contains("<IP>"));
    assert!(norm.contains("<IPV6>"));
    assert!(norm.contains("<UUID>"));
    assert!(norm.contains("<TIMESTAMP>"));
    assert!(norm.contains("<PID>"));
    assert!(norm.contains("<TID>"));
    assert!(norm.contains("<ID>"));
    assert!(norm.contains("<MEMORY_ADDR>"));

    // v3 folds 16-digit card, SSN, North American phone
    let v3 = fold_separated_numbers_v3(&normalize_exception_text(
        "card 4111-2222-3333-4444 ssn 123-45-6789 tel +1 (415) 555-0199",
    ));
    assert!(v3.contains("<CARD>"));
    assert!(v3.contains("<SSN>"));
    assert!(v3.contains("<PHONE>"));

    // v4 folds Amex 15-digit, 19-digit card, and E.164 international phone
    let v4 = fold_separated_numbers_v4(&fold_separated_numbers_v3(&normalize_exception_text(
        "amex 3782-822463-10005 card19 4111-2222-3333-4444-555 intl +44 20 7946 0958",
    )));
    assert_eq!(v4.matches("<CARD>").count(), 2);
    assert!(v4.contains("<PHONE>"));
}

#[test]
fn frame_normalization_stack_parsers_recursion_and_cap() {
    assert_eq!(collapse_long_digit_runs("chunk123456_v2"), "chunk<n>_v2");
    assert_eq!(
        normalize_frame_module("/app/src/orders/checkout/handler.abc123def.js?v=1#hash"),
        "orders/checkout/handler.js"
    );
    assert_eq!(normalize_frame_module("file:///a/b/c/d.ts"), "b/c/d.ts");
    assert_eq!(normalize_frame_module(""), "");

    assert_eq!(
        normalize_frame_function("async Object.processOrder [as run]"),
        "Object.processOrder [as run]"
    );
    assert_eq!(normalize_frame_function("anonymous"), "<anonymous>");
    assert_eq!(normalize_frame_function("<anonymous>"), "<anonymous>");

    // JS/TS stack trace (with library frame + in-app frames + recursion dedup)
    let js_stack = "\
TypeError: cannot read property
    at processOrder (/app/src/orders/checkout.ts:42:11)
    at processOrder (/app/src/orders/checkout.ts:45:11)
    at runMiddleware (/app/node_modules/express/lib/router.js:12:5)
    at /app/src/server/index.ts:99:3";
    let frames = parse_stack_trace(js_stack);
    assert_eq!(frames.len(), 4);
    assert!(frames[0].in_app);
    assert!(!frames[2].in_app);

    let key = grouping_key_v2(&ExceptionContent {
        exception_type: "TypeError".to_string(),
        message: "boom".to_string(),
        stack_trace: js_stack.to_string(),
    });
    assert_eq!(key.basis, ExceptionGroupingBasis::InAppFrames);
    assert_eq!(key.basis.as_str(), "in-app-frames");
    // Recursion dedup collapses consecutive identical processOrder frames
    assert_eq!(key.parts.len(), 2);

    // Python stack trace
    let py_stack = "\
Traceback (most recent call last):
  File \"/srv/app/billing/charge.py\", line 88, in create_charge
    raise ValueError('bad')
  File \"/usr/lib/python3/site-packages/urllib3/pool.py\", line 10, in urlopen";
    let py_frames = parse_stack_trace(py_stack);
    assert_eq!(py_frames.len(), 2);
    assert!(py_frames[0].in_app);
    assert!(!py_frames[1].in_app);

    // Java stack trace
    let java_stack = "\
java.lang.NullPointerException: missing
\tat com.acme.orders.OrderService.placeOrder(OrderService.java:104)
\tat java.lang.Thread.run(Thread.java:833)";
    let java_frames = parse_stack_trace(java_stack);
    assert_eq!(java_frames.len(), 2);
    assert!(java_frames[0].in_app);
    assert!(!java_frames[1].in_app);

    // Go/Rust stack trace
    let go_stack = "\
main.handleRequest(0x1)
\t/workspace/cmd/api/handler.go:77 +0x42";
    let go_frames = parse_stack_trace(go_stack);
    assert_eq!(go_frames.len(), 1);
    assert!(go_frames[0].in_app);

    // All-library stack trace falls back to AllFrames
    let lib_only = "\tat /app/node_modules/pkg/index.js:10:2";
    let lib_key = grouping_key_v2(&ExceptionContent {
        exception_type: "Err".to_string(),
        message: "m".to_string(),
        stack_trace: lib_only.to_string(),
    });
    assert_eq!(lib_key.basis, ExceptionGroupingBasis::AllFrames);

    // No frames -> Message basis; empty message -> TypeOnly basis
    let [msg_key, k3, k4] = grouping_keys(&ExceptionContent {
        exception_type: "RuntimeError".to_string(),
        message: "Payment failed for card 4111-2222-3333-4444".to_string(),
        stack_trace: String::new(),
    });
    assert_eq!(msg_key.basis, ExceptionGroupingBasis::Message);
    assert!(k3.parts[0].contains("<CARD>"));
    assert_eq!(k4.version, 4);

    let type_only = grouping_key_v2(&ExceptionContent {
        exception_type: "Panic".to_string(),
        message: String::new(),
        stack_trace: String::new(),
    });
    assert_eq!(type_only.basis, ExceptionGroupingBasis::Message);

    // 50-frame cap
    let many_frames: String = (0..80)
        .map(|i| format!("    at fn_{i} (/app/src/mod_{i}/file.ts:{i}:1)\n"))
        .collect();
    let capped = grouping_key_v2(&ExceptionContent {
        exception_type: "Err".to_string(),
        message: String::new(),
        stack_trace: many_frames,
    });
    assert_eq!(capped.parts.len(), 50);
}

#[test]
fn hmac_keyed_fingerprints_eight_candidates_and_rekey_resolution() {
    let secret = "super-secret-encryption-key";
    let project_id = "Proj-ABC";
    assert_eq!(
        derive_project_fingerprint_key(secret, project_id),
        derive_project_fingerprint_key(secret, "proj-abc")
    );

    let arrived = ExceptionContent {
        exception_type: "PaymentError".to_string(),
        message: "Declined card 4111-2222-3333-4444 for secret-token-value".to_string(),
        stack_trace: String::new(),
    };
    let stored_scrubbed = ExceptionContent {
        exception_type: "PaymentError".to_string(),
        message: "Declined card [REDACTED] for [REDACTED]".to_string(),
        stack_trace: String::new(),
    };

    // Scrubbing hid text outside folded slots -> HMAC-keyed primary!
    let arrived_norm = normalize_exception_text(&arrived.message);
    assert!(!is_changed_only_where_folded(
        &arrived_norm,
        &stored_scrubbed.message
    ));

    let fp = compute_occurrence_fingerprints(
        project_id,
        "svc-1",
        &arrived,
        Some(&stored_scrubbed),
        secret,
    );
    assert_eq!(fp.candidates.len(), 8);
    assert_eq!(fp.primary_fingerprint, fp.hashes.kv4);
    assert_eq!(fp.fingerprint_v1, fp.hashes.kv4);
    assert_ne!(fp.hashes.v4, fp.hashes.kv4);

    // Verify helper parity with sha256_hex & keyed helpers
    let v1_txt = grouping_text_v1(project_id, "svc-1", &arrived);
    assert_eq!(fp.hashes.v1, sha256_hex(&v1_txt));
    assert_eq!(
        fp.hashes.kv1,
        keyed_fingerprint_v1(secret, project_id, &v1_txt)
    );
    let [_, _, v4_key] = grouping_keys(&arrived);
    assert_eq!(
        fp.hashes.kv4,
        keyed_fingerprint_of_text(
            secret,
            project_id,
            &grouping_text(project_id, "svc-1", &v4_key)
        )
    );

    // When scrubbing ONLY hid a folded email slot -> unkeyed v4 is safe!
    let arrived_fold = ExceptionContent {
        exception_type: "AuthError".to_string(),
        message: "Login failed for alice@example.com".to_string(),
        stack_trace: String::new(),
    };
    let stored_fold = ExceptionContent {
        exception_type: "AuthError".to_string(),
        message: "Login failed for [REDACTED]".to_string(),
        stack_trace: String::new(),
    };
    let arrived_fold_norm = normalize_exception_text(&arrived_fold.message);
    assert!(is_changed_only_where_folded(
        &arrived_fold_norm,
        &stored_fold.message
    ));
    let fp_unkeyed = compute_occurrence_fingerprints(
        project_id,
        "svc-1",
        &arrived_fold,
        Some(&stored_fold),
        secret,
    );
    assert_eq!(fp_unkeyed.primary_fingerprint, fp_unkeyed.hashes.v4);
    assert_eq!(fp_unkeyed.candidates.len(), 8);

    // An exception stored under the legacy unkeyed v3 moves to kv3.
    assert_eq!(fp.rekeys.get(&fp.hashes.v3), Some(&fp.hashes.kv3));
}

#[test]
fn extract_exceptions_from_spans_and_logs_pre_scrub_vs_post_scrub() -> TestResult {
    // 1. Span extraction: only "exception" events extracted; "fault" ignored!
    let span = SpanItemV3 {
        id: "sp-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: Some("service".to_string()),
        start_time: "2026-01-01 00:00:00.000000000".to_string(),
        start_time_unix_nano: 100,
        end_time: "2026-01-01 00:00:01.000000000".to_string(),
        end_time_unix_nano: 200,
        duration_unix_nano: 100,
        trace_id: "a".repeat(32),
        span_id: "b".repeat(16),
        session_id: String::new(),
        parent_span_id: None,
        trace_state: None,
        name: Some("GET /checkout".to_string()),
        kind: Some("SPAN_KIND_SERVER".to_string()),
        is_root_span: true,
        is_entry_span: true,
        status_code: Some(2),
        status_message: Some("err".to_string()),
        has_exception: true,
        attributes: BTreeMap::from([
            ("resource.service.version".to_string(), "1.2.3".to_string()),
            (
                "resource.deployment.environment.name".to_string(),
                " prod ".to_string(),
            ),
            // The span's own are neither its release nor its environment.
            ("service.version".to_string(), "9.9.9".to_string()),
            (
                "deployment.environment.name".to_string(),
                "span-env".to_string(),
            ),
        ]),
        sent: SentAttributes::default(),
        entity_keys: vec!["ek1".to_string()],
        scalar_entity_keys: ScalarEntityKeys::default(),
        events: vec![
            json!({
                "name": "fault",
                "time": "2026-01-01T00:00:00.100Z",
                "timeUnixNano": "110",
                "attributes": { "exception.type": "Ignored" }
            }),
            json!({
                "name": "exception",
                "time": "2026-01-01T00:00:00.200Z",
                "timeUnixNano": "120",
                "attributes": {
                    "exception.type": "DatabaseError",
                    "exception.message": "Connection refused",
                    "exception.stacktrace": "    at connect (/app/src/db/pool.ts:55:9)",
                    "exception.escaped": "true"
                }
            }),
        ],
        links: Vec::new(),
        retention_date: "2026-01-16 00:00:00".to_string(),
        is_llm_span: false,
        llm_system: None,
        llm_operation: None,
        llm_request_model: None,
        llm_response_model: None,
        llm_agent_name: None,
        llm_tool_name: None,
        llm_input_tokens: 0,
        llm_output_tokens: 0,
        llm_total_tokens: 0,
        llm_cost: 0.0,
        llm_conversation_id: String::new(),
        llm_user_id: None,
        llm_user_email: None,
        llm_team: None,
        llm_call_kind: String::new(),
        llm_issues: Vec::new(),
        llm_failed_without_status: false,
        llm_user_message_preview: String::new(),
    };

    let now = Utc::now();
    let extracted = extract_exceptions_from_span(&span, None, "secret", now, 15);
    assert_eq!(extracted.len(), 1);
    assert_eq!(
        extracted[0].exception_type.as_deref(),
        Some("DatabaseError")
    );
    assert_eq!(extracted[0].escaped, Some(true));
    assert_eq!(extracted[0].release.as_deref(), Some("1.2.3"));
    assert_eq!(extracted[0].environment.as_deref(), Some("prod"));

    // 2. Log exception extraction: fingerprinted PRE-SCRUB, stored POST-SCRUB!
    let mut arrived_log = LogItemV3 {
        id: "lg-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: Some("service".to_string()),
        time: "2026-01-01 00:00:00.000000000".to_string(),
        time_unix_nano: 500,
        observed_time_unix_nano: Some(501),
        severity_text: "ERROR".to_string(),
        severity_number: 17,
        body: Some(
            "ValueError: secret-token-xyz failed\n    at pay (/app/src/pay.ts:10:2)".to_string(),
        ),
        trace_id: Some("a".repeat(32)),
        span_id: Some("b".repeat(16)),
        session_id: String::new(),
        flags: Some(1),
        attributes: BTreeMap::from([
            ("exception.type".to_string(), "ValueError".to_string()),
            (
                "exception.message".to_string(),
                "secret-token-xyz failed".to_string(),
            ),
            (
                "exception.stacktrace".to_string(),
                "    at pay (/app/src/pay.ts:10:2)".to_string(),
            ),
        ]),
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        retention_date: "2026-01-16 00:00:00".to_string(),
        dropped_attributes_count: Some(0),
    };
    let mut stored_log = arrived_log.clone();
    stored_log.attributes.insert(
        "exception.message".to_string(),
        "[REDACTED] failed".to_string(),
    );
    stored_log.body = Some("ValueError: [REDACTED] failed".to_string());

    let (log_exc, log_fps) =
        extract_exception_from_log(&arrived_log, &stored_log, "secret", now, 15)
            .ok_or("expected log exception")?;
    // Stored message is POST-SCRUB. What it arrived as dedupes to 4 hashes (stack-based v2/v3/v4
    // are one: [v1, kv1, v2, kv2]); the stored text's v1 comes first, then its v2 - the arrived
    // one's, in its own place - as Node's `findsGroupsOfStoredText` tries them.
    assert_eq!(log_exc.message.as_deref(), Some("[REDACTED] failed"));
    assert_eq!(log_exc.exception_type.as_deref(), Some("ValueError"));
    assert_eq!(log_exc.fingerprint.len(), 64);
    assert_eq!(log_fps.candidates.len(), 5);
    assert_eq!(log_fps.candidates[1], log_fps.hashes.v2);
    assert_eq!(log_fps.candidates[2], log_fps.hashes.v1);

    // Non-exception info log returns None
    arrived_log.severity_number = 9;
    arrived_log.attributes.clear();
    arrived_log.body = Some("Request served ok".to_string());
    assert!(extract_exception_from_log(&arrived_log, &arrived_log, "secret", now, 15).is_none());

    Ok(())
}

#[test]
fn exception_edge_cases_ports_unicode_truncation_rust_frames_and_folding() {
    // 1. All ExceptionGroupingBasis::as_str variants
    assert_eq!(
        ExceptionGroupingBasis::InAppFrames.as_str(),
        "in-app-frames"
    );
    assert_eq!(ExceptionGroupingBasis::AllFrames.as_str(), "all-frames");
    assert_eq!(ExceptionGroupingBasis::Message.as_str(), "message");

    // 2. Port normalization (with trailing slash/space vs non-port `:1234abc`), URL hex ID non-delimiter
    let norm = normalize_exception_text(
        "connect http://svc:8080/api/deadbeef1234/item and :9090x /users/abcdef01xyz at line.ts:42:10",
    );
    assert!(norm.contains(":<PORT>/"));
    assert!(norm.contains(":9090x"));
    assert!(norm.contains("/<ID>/"));

    // 3. v3 phone boundary rejections (preceded by word/plus or followed by alnum)
    let v3_skip = fold_separated_numbers_v3("ref415-555-0199 and 415-555-0199x");
    assert!(!v3_skip.contains("<PHONE>"));

    // 4. v4 intl phone boundary rejections & too-short digit count (<8 digits)
    let v4_skip = fold_separated_numbers_v4("x+44 20 7946 0958 and +44 20 7946 0958a and +1 23 45");
    assert!(!v4_skip.contains("<PHONE>"));

    // 5. Long digit runs at end of string + Unicode truncation safety (>MAX_FRAME_TEXT_LEN)
    assert_eq!(collapse_long_digit_runs("err_987654"), "err_<n>");
    let huge_path = format!("/app/{}/handler.ts", "é".repeat(500));
    assert!(!normalize_frame_module(&huge_path).is_empty());
    assert_eq!(normalize_frame_module("   "), "");

    // 6. Rust / C# / bare JS / Go stack frames + non-frame lines
    let mixed_stack = "\
Error: boom
    at /app/src/bare.js:10:2
    at MyNs.MyClass.Run(String x) in /src/MyClass.cs:line 42
   0: my_crate::service::handle
             at ./src/service.rs:123:5
   1: std::sys::backtrace::__rust_begin_short_backtrace
             at /rustc/std/src/sys.rs:10:1
random non frame text line";
    let frames = parse_stack_trace(mixed_stack);
    assert!(frames.len() >= 3);

    // 7. is_changed_only_where_folded edge cases:
    //    - identical strings -> true
    //    - >256 placeholders -> false
    //    - 0 placeholders and different -> false
    //    - multi-placeholder matching vs mismatching middle literal
    assert!(is_changed_only_where_folded("same", "same"));
    assert!(!is_changed_only_where_folded("plain a", "plain b"));
    let many_ph = "<EMAIL> ".repeat(260);
    assert!(!is_changed_only_where_folded(&many_ph, "x"));
    assert!(is_changed_only_where_folded(
        "user <EMAIL> from <IP> failed",
        "user [REDACTED] from [HASHED:abc] failed"
    ));
    assert!(!is_changed_only_where_folded(
        "user <EMAIL> from <IP> failed",
        "user [REDACTED] via [HASHED:abc] failed"
    ));

    // 8. An exception that no rule hid anything of stays under its fingerprint
    let content = ExceptionContent {
        exception_type: "IoError".into(),
        message: "disk full".into(),
        stack_trace: String::new(),
    };
    let fps = compute_occurrence_fingerprints("p1", "s1", &content, None, "sec");
    assert!(fps.candidates.contains(&fps.hashes.v2));
    assert!(fps.rekeys.is_empty(), "{:?}", fps.rekeys);

    // 9. Empty/blank secret still derives key cleanly
    assert_eq!(derive_project_fingerprint_key("", "p1").len(), 32);
}

#[test]
fn exception_final_edge_cases_anonymous_empty_frames_and_span_extract() {
    // Frame with empty module & anonymous function skipped in build_frame_parts
    let anon_frames = "    at (   )\n    at realFn (/app/src/a.ts:10:1)";
    let k = grouping_key_v2(&ExceptionContent {
        exception_type: "Err".into(),
        message: "m".into(),
        stack_trace: anon_frames.into(),
    });
    assert_eq!(k.parts.len(), 1);

    // JS frame with Windows path separator & bare .ts filename
    let win_stack = "    at C:\\app\\src\\mod.ts:10:2\n    at mod.js:5:1";
    let wf = parse_stack_trace(win_stack);
    assert_eq!(wf.len(), 2);

    // Multi-byte UTF-8 message truncated safely at >64 KiB boundary
    let huge_msg = "é".repeat(40_000);
    let mk = grouping_key_v2(&ExceptionContent {
        exception_type: "Huge".into(),
        message: huge_msg,
        stack_trace: String::new(),
    });
    assert!(!mk.parts.is_empty());

    // Empty span events + non-object event JSON safely skipped
    let mut sp = SpanItemV3 {
        id: "sp-e".into(),
        created_at: "2026-01-01 00:00:00".into(),
        project_id: "p1".into(),
        primary_entity_id: "s1".into(),
        primary_entity_type: None,
        start_time: "2026-01-01 00:00:00.000000000".into(),
        end_time: "2026-01-01 00:00:01.000000000".into(),
        start_time_unix_nano: 1,
        duration_unix_nano: 1,
        end_time_unix_nano: 2,
        trace_id: "a".repeat(32),
        span_id: "b".repeat(16),
        session_id: String::new(),
        parent_span_id: None,
        trace_state: None,
        attributes: BTreeMap::new(),
        sent: SentAttributes::default(),
        entity_keys: vec![],
        scalar_entity_keys: ScalarEntityKeys::default(),
        events: vec![
            json!(123),
            json!({"name": "exception", "attributes": {"exception.escaped": false}}),
        ],
        links: vec![],
        status_code: None,
        status_message: None,
        name: None,
        kind: None,
        has_exception: true,
        is_root_span: true,
        is_entry_span: true,
        is_llm_span: false,
        llm_system: None,
        llm_operation: None,
        llm_request_model: None,
        llm_response_model: None,
        llm_agent_name: None,
        llm_tool_name: None,
        llm_input_tokens: 0,
        llm_output_tokens: 0,
        llm_total_tokens: 0,
        llm_cost: 0.0,
        llm_conversation_id: String::new(),
        llm_user_id: None,
        llm_user_email: None,
        llm_team: None,
        llm_call_kind: String::new(),
        llm_issues: vec![],
        llm_failed_without_status: false,
        llm_user_message_preview: String::new(),
        retention_date: "2026-01-16 00:00:00".into(),
    };
    let exs = extract_exceptions_from_span(&sp, None, "sec", Utc::now(), 15);
    assert_eq!(exs.len(), 1);
    assert_eq!(exs[0].escaped, Some(false));
    sp.events.clear();
    assert!(extract_exceptions_from_span(&sp, None, "sec", Utc::now(), 15).is_empty());

    // Log exception with `exception.escaped = "true"`, `exception.message` absent (no text of the
    // record is one, as in Node),
    // plus `parse_stack_trace` frame without line number and `at fn (file.js` (missing closing paren)
    let log_fb = LogItemV3 {
        id: "lg-fb".into(),
        created_at: "2026-01-01 00:00:00".into(),
        project_id: "p1".into(),
        primary_entity_id: "s1".into(),
        primary_entity_type: None,
        time: "2026-01-01 00:00:00.000000000".into(),
        time_unix_nano: 1,
        severity_text: "ERROR".into(),
        severity_number: 17,
        attributes: BTreeMap::from([
            ("exception.type".into(), "Err".into()),
            ("exception.escaped".into(), "true".into()),
        ]),
        sent: SentAttributes::default(),
        entity_keys: vec![],
        scalar_entity_keys: ScalarEntityKeys::default(),
        trace_id: None,
        span_id: None,
        session_id: String::new(),
        body: Some("the record's text".into()),
        observed_time_unix_nano: None,
        dropped_attributes_count: None,
        flags: None,
        retention_date: "2026-01-16 00:00:00".into(),
    };
    let extracted_log = extract_exception_from_log(&log_fb, &log_fb, "sec", Utc::now(), 15);
    assert!(extracted_log.is_some());
    if let Some((row, _)) = extracted_log {
        assert_eq!(row.escaped, Some(true));
        assert_eq!(row.message, None);
    }

    let edge_frames = parse_stack_trace(
        "    at bareFn (native)\n    at broken (unclosed\n    at C:\\win\\file.ts:12\n    at /x.ts:1:2",
    );
    assert_eq!(edge_frames.len(), 1, "{edge_frames:?}");
}

/*
 * What Node's ExceptionSanitizer.ts and ExceptionGrouping.ts return for the
 * same input (run through an esbuild bundle of those modules on Node v26).
 */
#[test]
fn folds_keep_numbers_run_into_words_as_node_does() {
    // foldSeparatedNumbers: a phone number running into a word is no phone number.
    assert_eq!(
        fold_separated_numbers_v3("call 555-123-4567x now"),
        "call 555-123-4567x now"
    );
    assert_eq!(
        fold_separated_numbers_v3("call 555-123-4567 now"),
        "call <PHONE> now"
    );
    // foldSeparatedNumbersV4: nor is an international one after a word
    // character or a "+", or before a word character or a "<".
    for kept in [
        "a+44 20 7946 0958 failed",
        "++44 20 7946 0958 failed",
        "call +44 20 7946 0958x failed",
        "call +44 20 7946 0958<b failed",
    ] {
        assert_eq!(fold_separated_numbers_v4(kept), kept);
    }
    assert_eq!(
        fold_separated_numbers_v4("call +44 20 7946 0958 failed"),
        "call <PHONE> failed"
    );
    // A number that opens the message has nothing before it to run into.
    assert_eq!(
        fold_separated_numbers_v4("+44 20 7946 0958 failed"),
        "<PHONE> failed"
    );
    assert_eq!(
        fold_separated_numbers_v3("555-123-4567 failed"),
        "<PHONE> failed"
    );
}

#[test]
fn frame_module_of_a_bare_host_is_the_host_as_in_node() {
    assert_eq!(
        normalize_frame_module("https://cdn.example.com"),
        "cdn.example.com"
    );
    assert_eq!(
        normalize_frame_module("https://cdn.example.com/static/js/main.3f2a9c1b.js?v=1#x"),
        "static/js/main.js"
    );
}

#[test]
fn frame_text_is_cut_at_1024_utf16_units_as_node_slices_it() {
    // Node: fileName.slice(0, 1024) counts UTF-16 code units, not bytes.
    let accented = normalize_frame_function(&"é".repeat(1100));
    assert_eq!(accented.chars().count(), 1024);
    assert_eq!(
        normalize_frame_module(&"é".repeat(1100)).chars().count(),
        1024
    );
    // An astral character the cut halves leaves a lone surrogate in Node,
    // which UTF-8 (and so every fingerprint hash) writes as U+FFFD.
    let astral = normalize_frame_function(&format!("a{}", "😀".repeat(600)));
    assert_eq!(astral.encode_utf16().count(), 1024);
    assert!(astral.ends_with("😀\u{FFFD}"));
    // A message is cut at 64 Ki units the same way before it is grouped.
    let long_message = ExceptionContent {
        exception_type: "Error".to_string(),
        message: "é".repeat(40_000),
        stack_trace: String::new(),
    };
    let key = grouping_key_v2(&long_message);
    assert_eq!(key.parts.len(), 1);
    assert_eq!(key.parts[0].chars().count(), 40_000);
}

#[test]
fn changed_only_where_folded_reads_adjacent_placeholders_as_node_does() {
    // isChangedOnlyWhereFolded: two placeholders side by side leave an empty
    // literal between them, which matches anywhere.
    assert!(is_changed_only_where_folded("a<UUID><EMAIL>b", "aXYb"));
    assert!(is_changed_only_where_folded(
        "x<UUID>m<EMAIL><IP>y",
        "x1m23y"
    ));
    assert!(!is_changed_only_where_folded(
        "x<UUID>m<EMAIL><IP>y",
        "x1n23y"
    ));
}

#[test]
fn stack_lines_the_parser_cannot_read_leave_the_message_as_in_node() {
    let key_of = |stack: &str| {
        grouping_key_v2(&ExceptionContent {
            exception_type: "Error".to_string(),
            message: "boom".to_string(),
            stack_trace: stack.to_string(),
        })
    };
    // A Python frame whose file name never closes, and a JS frame whose
    // parentheses are the wrong way round, are no frames.
    for unread in [
        "Traceback (most recent call last):\n  File \"/app/src/cart.py, line 42, in checkout\nValueError: boom",
        "Error: boom\n    at foo) bar (baz",
    ] {
        let key = key_of(unread);
        assert_eq!(key.basis, ExceptionGroupingBasis::Message);
        assert_eq!(key.parts, vec!["boom".to_string()]);
    }
    // A bare "at file:line:col" frame without a directory is read by its extension.
    for (stack, part) in [
        ("Error: boom\n    at cart.ts:10:5", "cart.ts|<anonymous>"),
        ("Error: boom\n    at cart.js:10:5", "cart.js|<anonymous>"),
    ] {
        let key = key_of(stack);
        assert_eq!(key.basis, ExceptionGroupingBasis::InAppFrames);
        assert_eq!(key.parts, vec![part.to_string()]);
    }
}

#[test]
fn grouping_v1_text_and_fingerprints_are_the_ones_node_makes() {
    // ExceptionUtil.getGroupingTextV1: project id, primary entity id,
    // normalized message, normalized stack trace and type, run together.
    let content = ExceptionContent {
        exception_type: " TypeError ".to_string(),
        message: "  Cannot read id=42 of undefined  ".to_string(),
        stack_trace: "TypeError: x\n    at f (/app/a.js:1:2)\n".to_string(),
    };
    let text = grouping_text_v1("proj-1", "svc-1", &content);
    assert_eq!(
        text,
        "proj-1svc-1  Cannot read id=<ID> of undefined  TypeError: x\n    at f (/app/a.js:<LINE>:<COL>)\n TypeError "
    );
    // Node: fingerprintSha256(text) and KeyedExceptionFingerprint.ofFirstGroupingText
    // with ENCRYPTION_SECRET "test-secret".
    let v1 = "e2d7602a9c7792af0d4a2dbc0a4af159032365f3e2eb1f6f73f6a93e03b6be0a";
    let kv1 = "3befd46f605812e3fd94594756fe59778a2329d6ad4c895bfddec59bde9af4e1";
    assert_eq!(sha256_hex(&text), v1);
    assert_eq!(keyed_fingerprint_v1("test-secret", "proj-1", &text), kv1);
    let fps = compute_occurrence_fingerprints("proj-1", "svc-1", &content, None, "test-secret");
    assert_eq!(fps.hashes.v1, v1);
    assert_eq!(fps.hashes.kv1, kv1);
    assert_eq!(fps.fingerprint_v1, v1);
}

/// An exception is grouped by the first 65,536 characters of its message and as many of its stack
/// trace. What a span brings beyond that, which may be megabytes, is not gone over.
#[test]
fn what_is_past_the_first_65_536_characters_of_a_text_does_not_count_for_its_group() {
    let text = |length: usize| -> String {
        let words = "the order was not found, or someone else took it: ";
        words.chars().cycle().take(length).collect()
    };
    let fingerprints = |message: String, stack_trace: String| {
        let content = ExceptionContent {
            exception_type: "Error".to_string(),
            message,
            stack_trace,
        };
        compute_occurrence_fingerprints("proj-1", "svc-1", &content, None, "secret").candidates
    };
    let most = 64 * 1024;
    let all_counts = fingerprints(text(most), text(most));
    assert_ne!(fingerprints(text(most - 1), text(most)), all_counts);
    assert_ne!(fingerprints(text(most), text(most - 1)), all_counts);
    for longer in [most + 1, 4 * most] {
        assert_eq!(fingerprints(text(longer), text(longer)), all_counts);
    }
}

/// To read a long exception takes long all the same: it is done apart from what else its thread
/// has to do.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn others_go_on_while_a_long_exception_is_read(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let reads = async {
        let others = OtherWork::begin();
        for (words, goes_on) in [(10, false), (15_000, true)] {
            let long = declared(&"no such order ".repeat(words), Value::Null);
            let span = span_row_with_events(json!([long])).map_err(|error| error.to_string())?;
            let read = || async {
                let read = extract_exceptions_from_span(&span, None, "secret", Utc::now(), 15);
                assert_eq!(read.len(), 1);
            };
            assert_eq!(others.goes_on_during(read).await, goes_on, "{words} words");

            let trace = KeyValue {
                key: "exception.stacktrace".to_string(),
                value: AnyValue::String("no such order ".repeat(words)),
            };
            let record = OtlpLogRecord {
                attributes: vec![trace],
                ..OtlpLogRecord::default()
            };
            let log = log_record_to_row(&record, None, None, &context());
            let read = || async {
                assert!(extract_exception_from_log(&log, &log, "secret", Utc::now(), 15).is_some());
            };
            assert_eq!(
                others.goes_on_during(read).await,
                goes_on,
                "a log of {words} words"
            );
        }
        Ok(())
    };
    tokio::spawn(reads).await?
}

/// The span a test sends with `events`, as ingest first makes its row.
fn span_row_with_events(events: Value) -> Result<SpanItemV3, Box<dyn std::error::Error>> {
    let request = decode_traces_json(
        json!({"resourceSpans": [{
            "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "checkout"}}]},
            "scopeSpans": [{"scope": {}, "spans": [{
                "traceId": "0af7651916cd43dd8448eb211c80319c",
                "spanId": "b7ad6b7169203331",
                "name": "POST /pay",
                "kind": 2,
                "startTimeUnixNano": "1767225600000000000",
                "endTimeUnixNano": "1767225600100000000",
                "events": events,
            }]}],
        }]})
        .to_string()
        .as_bytes(),
    )?;
    let resource_spans = request.resource_spans.first().ok_or("no resource")?;
    let scope_spans = resource_spans.scope_spans.first().ok_or("no scope")?;
    let span = scope_spans.spans.first().ok_or("no span")?;
    Ok(span_to_row(
        span,
        resource_spans.resource.as_ref(),
        scope_spans.scope.as_ref(),
        &context(),
    ))
}

fn context() -> RowMaterializeContext {
    RowMaterializeContext {
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: "Service".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now: Utc::now(),
    }
}

fn declared(message: &str, class: Value) -> Value {
    json!({
        "name": "exception",
        "timeUnixNano": "1767225600050000000",
        "attributes": [
            {"key": "exception.type", "value": {"stringValue": "Error"}},
            {"key": "exception.message", "value": {"stringValue": message}},
            {"key": "error.class", "value": class},
        ],
    })
}

/// #15489: only the two classes Node's `isNonActionableErrorClass` names declare an exception no
/// defect, spelled as they are; any other value, or none, stays an Issue.
#[test]
fn only_a_user_error_or_an_expected_denial_is_no_defect() {
    assert!(is_non_actionable_error_class(Some("user-error")));
    assert!(is_non_actionable_error_class(Some("expected-denial")));
    for other in [
        "code-fault",
        "infrastructure",
        "unknown",
        "USER-ERROR",
        " user-error",
        "",
    ] {
        assert!(!is_non_actionable_error_class(Some(other)), "{other}");
    }
    assert!(!is_non_actionable_error_class(None));

    let event = |name: &str, attributes: Value| json!({"name": name, "attributes": attributes});
    assert!(is_reported_exception_event(&event("exception", json!({}))));
    assert!(is_reported_exception_event(&json!({"name": "exception"})));
    assert!(is_reported_exception_event(&event(
        "exception",
        json!({"error.class": 1})
    )));
    assert!(!is_reported_exception_event(&event(
        "exception",
        json!({"error.class": "expected-denial"})
    )));
    // A fault event is never an exception, whatever it declares.
    assert!(!is_reported_exception_event(&event("fault", json!({}))));
}

/// #15489: a span whose only exception its emitter declared no defect has none, as Node's
/// `getSpanEvents` set `hasException`; its event is stored as it came.
#[test]
fn a_span_whose_only_exception_is_no_defect_has_none() -> TestResult {
    let denied = span_row_with_events(json!([declared(
        "Password is wrong",
        json!({"stringValue": "expected-denial"})
    )]))?;
    assert!(!denied.has_exception);
    assert_eq!(denied.events.len(), 1);
    assert!(extract_exceptions_from_span(&denied, None, "secret", Utc::now(), 15).is_empty());

    let failed = span_row_with_events(json!([
        declared(
            "Password is wrong",
            json!({"stringValue": "expected-denial"})
        ),
        declared(
            "Upstream timed out",
            json!({"stringValue": "infrastructure"})
        ),
    ]))?;
    assert!(failed.has_exception);
    Ok(())
}

/// #15489: what an exception's emitter declared is read as the event arrived, before any rule
/// (Node's `getSpanEvents` reads it before `collectSpanExceptions` scrubs): a rule that hides
/// `error.class` leaves a declared one no Issue, and one that writes it cannot silence one. What
/// is stored is what the rules left.
#[test]
fn an_event_s_declared_class_is_read_as_it_arrived() -> TestResult {
    let mut span = span_row_with_events(json!([
        declared("Coupon has expired", json!({"stringValue": "user-error"})),
        declared(
            "Upstream timed out",
            json!({"stringValue": "infrastructure"})
        ),
    ]))?;
    let arrived = span.events.clone();
    for (event, scrubbed) in span.events.iter_mut().zip(["[REDACTED]", "user-error"]) {
        event["attributes"]["error.class"] = json!(scrubbed);
    }

    let rows: Vec<_> = extract_exceptions_with_fingerprints_from_span(
        &span,
        Some(&arrived),
        "secret",
        Utc::now(),
        15,
    )
    .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0.message.as_deref(), Some("Upstream timed out"));
    assert_eq!(
        rows[0].0.attributes.get("error.class").map(String::as_str),
        Some("user-error")
    );

    // With nothing scrubbed, the stored event is the arrived one.
    let rows = extract_exceptions_from_span(&span, None, "secret", Utc::now(), 15);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message.as_deref(), Some("Coupon has expired"));
    Ok(())
}

fn stored(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// #15594: a resource's environment is the first of its two keys that holds a non-blank value,
/// trimmed (Node's `readDeploymentEnvironment`), and its release its `service.version`: never one
/// the span or the record sets on itself.
#[test]
fn an_exception_s_environment_and_release_are_its_resource_s() {
    let environment =
        |entries: &[(&str, &str)]| read_deployment_environment(&stored(entries), "resource.");
    assert_eq!(
        environment(&[("resource.deployment.environment.name", " production ")]).as_deref(),
        Some("production")
    );
    // A blank new key falls through to the old one; a set one wins over it.
    assert_eq!(
        environment(&[
            ("resource.deployment.environment.name", " \t"),
            ("resource.deployment.environment", "staging\n"),
        ])
        .as_deref(),
        Some("staging")
    );
    assert_eq!(
        environment(&[
            ("resource.deployment.environment.name", "prod"),
            ("resource.deployment.environment", "staging"),
        ])
        .as_deref(),
        Some("prod")
    );
    assert_eq!(
        environment(&[("deployment.environment.name", "span-env")]),
        None
    );
    assert_eq!(
        environment(&[("resource.deployment.environment", "  ")]),
        None
    );
    // Keys read with no prefix, as a resource's own attributes are named.
    assert_eq!(
        read_deployment_environment(&stored(&[("deployment.environment", "qa")]), "").as_deref(),
        Some("qa")
    );

    assert_eq!(
        read_resource_release(&stored(&[("resource.service.version", "1.4.2")])).as_deref(),
        Some("1.4.2")
    );
    assert_eq!(
        read_resource_release(&stored(&[("service.version", "9.9.9")])),
        None
    );
    assert_eq!(
        read_resource_release(&stored(&[("resource.service.version", "")])),
        None
    );
}
