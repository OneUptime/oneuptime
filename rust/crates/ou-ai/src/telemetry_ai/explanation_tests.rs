use chrono::TimeZone;
use serde_json::{json, Map};

use super::*;

#[test]
fn explanation_prompt_span_attrs_changes_and_response_parser_cover_all_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let attrs: Map<String, Value> = json!({
        "http.route": "/orders/:id",
        "http.status_code": 500,
        "ignored.attr": "secret",
        "db.system": true
    })
    .as_object()
    .cloned()
    .ok_or("obj")?;
    let picked = pick_explanation_span_attributes(&attrs);
    assert_eq!(
        picked.get("http.route").map(String::as_str),
        Some("/orders/:id")
    );
    assert_eq!(
        picked.get("http.status_code").map(String::as_str),
        Some("500")
    );
    assert!(!picked.contains_key("ignored.attr"));
    assert!(!picked.contains_key("db.system"));

    let ts = Utc
        .with_ymd_and_hms(2026, 12, 18, 10, 0, 0)
        .single()
        .ok_or("date")?;
    let ev = ExceptionExplanationEvidence {
        exception_type: String::new(),
        message: String::new(),
        stack_trace: "Error: boom\n    at /app/src/a.ts:10:2\n".to_string(),
        resource_name: None,
        resource_type: None,
        environment: None,
        occurrence_count: 7,
        first_seen_at: Some(ts),
        last_seen_at: Some(ts),
        first_seen_in_release: None,
        last_seen_in_release: Some("v2.0".to_string()),
        unhandled: false,
        error_class: Some("timeout".to_string()),
        is_resolved: false,
        regressed_at: Some(ts),
        latest_occurrence: Some(ExplanationOccurrence {
            time: Some(ts),
            release: Some("v2.0".to_string()),
            environment: Some("prod".to_string()),
            span_name: Some("GET /orders".to_string()),
            span_attributes: picked,
        }),
        spans: vec![
            ExplanationSpan {
                name: String::new(),
                kind: String::new(),
                status_code: Some(1),
                duration_ms: Some(f64::NAN),
                is_exception_span: false,
            },
            ExplanationSpan {
                name: "db.query".to_string(),
                kind: "Client".to_string(),
                status_code: Some(0),
                duration_ms: Some(4.2),
                is_exception_span: false,
            },
        ],
        logs: vec![ExplanationLog {
            time: Some(ts),
            severity: String::new(),
            body: "pool exhausted".to_string(),
        }],
        changes: vec![ExplanationChange {
            time: ts,
            event_type: String::new(),
            title: String::new(),
            version: Some("v2.0".to_string()),
            commit_sha: Some("abcdef0123456789".to_string()),
        }],
        code_owners: None,
    };
    let prompt = build_exception_explanation_prompt(&ev);
    assert!(prompt.contains("Type: unknown"));
    assert!(prompt.contains("Message: (no message)"));
    assert!(prompt.contains("Earlier triage classified it as: timeout"));
    assert!(prompt.contains("It was resolved, and came back at"));
    assert!(prompt.contains("Release: v2.0"));
    assert!(prompt.contains("(unnamed) (span, ok)"));
    assert!(prompt.contains("db.query (Client, unset, 4 ms)"));
    assert!(prompt.contains("Unspecified: pool exhausted"));
    assert!(prompt.contains("change: (untitled), version v2.0, commit abcdef012345"));

    // All confidence and category variants + float integer line number + missing file/non-object frame
    for (conf, expected_conf) in [("high", "high"), ("medium", "medium"), ("other", "low")] {
        assert_eq!(read_confidence(Some(&json!(conf))), expected_conf);
    }
    for (cat, expected_cat) in [
        ("code", "code"),
        ("dependency", "dependency"),
        ("infrastructure", "infrastructure"),
        ("user-input", "user-input"),
        ("configuration", "configuration"),
        ("other", "unknown"),
    ] {
        assert_eq!(read_category(Some(&json!(cat))), expected_cat);
    }

    let raw = json!({
        "summary": "DB pool exhausted",
        "rootCause": "Connection leak",
        "suggestedFix": "Close connections",
        "confidence": "high",
        "category": "infrastructure",
        "suspectFrames": [
            "not-an-object",
            {"file": ""},
            {"file": "/app/src/a.ts", "line": 10.0, "function": ""}
        ],
        "nextSteps": ["Restart", "Patch"]
    });
    let parsed = read_exception_ai_explanation(Some(&raw)).ok_or("parsed")?;
    assert_eq!(parsed.suspect_frames.len(), 1);
    assert_eq!(parsed.suspect_frames[0].line, Some(10));
    assert_eq!(parsed.suspect_frames[0].function, None);
    assert!(read_exception_ai_explanation(None).is_none());
    assert!(read_exception_ai_explanation(Some(&json!("not-obj"))).is_none());
    Ok(())
}
