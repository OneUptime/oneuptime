use std::collections::HashSet;

use serde_json::json;

use super::{
    build_episode_key, extract_raw_service_name, merge_duplicate_nodes, truncate_text,
    CorrelatableInsightInput, CorrelationEvidence, CorrelatorSource, NormalizedNode,
    WorkingEpisode,
};

fn node(fp: &str, source: CorrelatorSource, severity: &str, start: Option<i64>) -> NormalizedNode {
    NormalizedNode {
        fingerprint: fp.to_string(),
        insight_type: "ErrorSpike".to_string(),
        title: format!("Title {fp}"),
        severity: severity.to_string(),
        source,
        insight_id: Some(format!("id-{fp}")),
        read_through: Some("svc-1".to_string()),
        service_id: "svc-1".to_string(),
        service_name: "checkout".to_string(),
        display_service_name: "Checkout".to_string(),
        impact_priority_score: Some(50.0),
        commit_sha: Some("abc1234".to_string()),
        release_version: Some("v1.0.0".to_string()),
        window_start_ms: start,
        window_end_ms: start.map(|s| s + 60_000),
        has_fix_dispatched: false,
        fix_ai_run_id: None,
        existing_episode_key: None,
    }
}

#[test]
fn correlator_helpers_cover_truncation_service_extraction_merge_and_episode_disambiguation() {
    let ev1 = CorrelationEvidence {
        episode_key: "ep-1".to_string(),
        is_primary: true,
        primary_fingerprint: "fp-1".to_string(),
        correlated_count: 2,
        suppress_duplicate_fix_dispatch: false,
        unified_summary: "summary".to_string(),
        correlated_types: vec!["ErrorSpike".to_string()],
        correlated_services: None,
        correlated_summaries: Vec::new(),
        commit_sha: None,
        release_version: None,
        truncated_sibling_count: None,
        correlated_at: None,
    };
    let mut ev2 = ev1.clone();
    assert!(ev1.same_as(&ev2));
    ev2.suppress_duplicate_fix_dispatch = true;
    assert!(!ev1.same_as(&ev2));

    assert_eq!(truncate_text("hello", 10), "hello");
    assert_eq!(truncate_text("hello", 1), "h");
    assert_eq!(truncate_text("hello world", 6), "hello…");

    let log_spike_item = CorrelatableInsightInput {
        fingerprint: "fp-log".to_string(),
        insight_type: "LogSpike".to_string(),
        title: "Spike".to_string(),
        severity: "High".to_string(),
        source: CorrelatorSource::Candidate,
        insight_id: None,
        telemetry_service_id: None,
        service_name: None,
        evidence: Some(json!({
            "logSpike": { "topServices": [{ "serviceName": "payments-api" }] }
        })),
        impact_priority_score: None,
        commit_sha: None,
        release_version: None,
        detected_at: None,
        first_seen_at: None,
        last_seen_at: None,
        has_fix_dispatched: false,
        fix_ai_run_id: None,
    };
    assert_eq!(extract_raw_service_name(&log_spike_item), "payments-api");

    let llm_item = CorrelatableInsightInput {
        evidence: Some(json!({ "llmCostRegression": { "serviceName": "chat-svc" } })),
        ..log_spike_item
    };
    assert_eq!(extract_raw_service_name(&llm_item), "chat-svc");

    // Merge candidate vs open (both orders) and same-source ordering.
    let cand = node("fp-a", CorrelatorSource::Candidate, "High", Some(2000));
    let open = node("fp-a", CorrelatorSource::OpenInsight, "Medium", Some(1000));
    let m1 = merge_duplicate_nodes(&open, &cand);
    assert_eq!(m1.source, CorrelatorSource::Candidate);
    assert_eq!(m1.window_start_ms, Some(1000));

    // Read by the same people, or as nobody knows by whom.
    assert_eq!(m1.read_through.as_deref(), Some("svc-1"));
    let mut elsewhere = open.clone();
    elsewhere.read_through = Some("svc-2".to_string());
    assert_eq!(merge_duplicate_nodes(&elsewhere, &cand).read_through, None);

    let low = node("fp-a", CorrelatorSource::Candidate, "Low", Some(3000));
    let m2 = merge_duplicate_nodes(&low, &cand);
    assert_eq!(m2.severity, "High");

    // Episode key collision disambiguation (both with and without window_start_ms).
    let primary = node("fp-dup", CorrelatorSource::Candidate, "High", Some(5000));
    let mut working = WorkingEpisode {
        anchor: primary.clone(),
        members: vec![primary.clone()],
        commit_sha: Some("deadbeef".to_string()),
        release_version: None,
        window_start_ms: Some(5000),
        window_end_ms: Some(10_000),
    };
    let mut used = HashSet::new();
    let k1 = build_episode_key(&working, &primary, &mut used);
    let k2 = build_episode_key(&working, &primary, &mut used);
    assert_ne!(k1, k2);
    working.window_start_ms = None;
    let k3 = build_episode_key(&working, &primary, &mut used);
    assert_ne!(k1, k3);

    // Existing episode key reuse + service_name and "global" scope fallbacks
    let mut with_existing = primary.clone();
    with_existing.existing_episode_key = Some("ep-existing-1".to_string());
    assert_eq!(
        build_episode_key(&working, &with_existing, &mut used),
        "ep-existing-1"
    );
    let mut name_only = primary.clone();
    name_only.service_id = String::new();
    name_only.service_name = "checkout".to_string();
    assert!(build_episode_key(&working, &name_only, &mut used).starts_with("ep-"));
    let mut global_only = primary;
    global_only.service_id = String::new();
    global_only.service_name = String::new();
    assert!(build_episode_key(&working, &global_only, &mut used).starts_with("ep-"));
}
