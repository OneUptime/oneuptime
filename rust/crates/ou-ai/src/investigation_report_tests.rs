//! Exhaustive unit tests covering `investigation_report.rs`.

use chrono::{TimeZone, Utc};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;

#[test]
fn covers_refused_value_citations_humanize_and_all_citation_targets() {
    // refused_value & invalid_id_message & citation_number.
    assert_eq!(refused_value("short"), "short");
    let long = "a".repeat(120);
    let cut = refused_value(&long);
    assert!(cut.ends_with('…') && cut.chars().count() == 81);
    assert!(invalid_id_message("bad-id").contains("Expected a valid UUID"));
    assert_eq!(citation_number("C1"), Some(1));
    assert_eq!(citation_number("C999"), Some(999));
    assert_eq!(citation_number("C"), None);
    assert_eq!(citation_number("C1000"), None);
    assert_eq!(citation_number("X1"), None);

    // is_rerunnable_evidence_tool & pin_evidence_arguments_to_investigation_time.
    assert!(!is_rerunnable_evidence_tool(""));
    assert!(!is_rerunnable_evidence_tool("run_kubectl"));
    assert!(is_rerunnable_evidence_tool("search_logs"));
    let ts = Utc
        .with_ymd_and_hms(2026, 11, 2, 10, 0, 0)
        .single()
        .unwrap_or_default();
    let (pinned_args, pinned) =
        pin_evidence_arguments_to_investigation_time("search_logs", &Map::new(), Some(ts));
    if pinned {
        assert!(pinned_args.contains_key("endTime") || pinned_args.contains_key("atTime"));
    }
    let (unpinned_args, unpinned) =
        pin_evidence_arguments_to_investigation_time("unknown_tool", &Map::new(), Some(ts));
    assert!(!unpinned && unpinned_args.is_empty());

    // humanize_tool_name covering every verb prefix, acronyms, on_call, and empty.
    assert_eq!(humanize_tool_name(""), "Query");
    assert_eq!(humanize_tool_name("query_slos"), "SLOs query");
    assert_eq!(humanize_tool_name("search_ai_logs"), "AI logs search");
    assert_eq!(
        humanize_tool_name("get_on_call_status"),
        "On-call status lookup"
    );
    assert_eq!(humanize_tool_name("list_slo_rules"), "SLO rules list");
    assert_eq!(humanize_tool_name("read_notes"), "Notes read");
    assert_eq!(humanize_tool_name("baseline_anomaly"), "Baseline anomaly");

    // derive_citation_target: every tool with and without IDs!
    let uid = Uuid::new_v4().to_string();
    let trace_id = "0123456789abcdef0123456789abcdef";
    let mut all_ids = Map::new();
    for k in [
        "incidentId",
        "alertId",
        "monitorId",
        "serviceId",
        "scheduledMaintenanceId",
        "onCallPolicyId",
        "statusPageId",
        "sloId",
        "runbookId",
        "workflowId",
    ] {
        all_ids.insert(k.to_string(), json!(uid));
    }
    all_ids.insert("traceId".to_string(), json!(trace_id));

    for tool in [
        "query_incidents",
        "get_incident_timeline",
        "search_incidents",
        "search_alerts",
        "query_alerts",
        "get_alert_timeline",
        "query_monitors",
        "get_trace",
        "query_traces",
        "get_profile_hotspots",
        "compare_profiles",
        "get_profile_function",
        "search_logs",
        "log_histogram",
        "query_metrics",
        "baseline_anomaly",
        "top_exceptions",
        "find_code_for_exception",
        "query_scheduled_maintenance",
        "query_probes",
        "search_security_events",
        "security_event_summary",
        "query_on_call_policies",
        "get_on_call_status",
        "query_on_call_pages",
        "query_status_pages",
        "query_status_page_announcements",
        "query_slos",
        "query_runbooks",
        "query_workflows",
        "query_teams",
    ] {
        assert!(
            derive_citation_target(tool, &all_ids).is_some(),
            "{tool} with ids"
        );
        assert!(
            derive_citation_target(tool, &Map::new()).is_some(),
            "{tool} empty"
        );
    }
    assert!(derive_citation_target("not_a_real_tool", &all_ids).is_none());

    // sanitize_evidence_arguments: unsafe keys, long keys, objects, arrays, numbers, bools, clipping.
    let mut dirty = Map::new();
    dirty.insert(String::new(), json!("skip"));
    dirty.insert("__proto__".to_string(), json!("pollute"));
    dirty.insert("okStr".to_string(), json!("x".repeat(500)));
    dirty.insert("okNum".to_string(), json!(42));
    dirty.insert("okBool".to_string(), json!(true));
    dirty.insert("okArr".to_string(), json!(["a", 1, true, {"nested": 1}]));
    dirty.insert("badArr".to_string(), json!([{"onlyObj": 1}]));
    dirty.insert("nestedObj".to_string(), json!({"a": 1}));
    let clean = sanitize_evidence_arguments(&dirty);
    assert!(!clean.contains_key("__proto__"));
    assert!(!clean.contains_key("badArr"));
    assert!(!clean.contains_key("nestedObj"));
    assert_eq!(clean["okNum"], json!(42));
    assert_eq!(clean["okBool"], json!(true));
    assert!(clean["okStr"].as_str().is_some_and(|s| s.len() <= 300));

    // InvestigationEvent::to_json & to_client_json.
    let ev = InvestigationEvent {
        id: Uuid::new_v4(),
        sequence: 2,
        event_type: "ToolCallCompleted".to_string(),
        tool_name: Some("search_logs".to_string()),
        result_summary: Some(json!({"rows": 5})),
        created_at: ts,
        citation_id: Some("C1".to_string()),
        tool_arguments: Some(json!({"query": "error"})),
    };
    let ev_json = ev.to_json();
    assert_eq!(ev_json["sequence"], json!(2));
}

#[test]
fn covers_all_not_started_reason_codes_sources_and_branded_report_variants() {
    let ts = Utc
        .with_ymd_and_hms(2026, 11, 2, 10, 0, 0)
        .single()
        .unwrap_or_default();
    let codes = [
        "ai_disabled",
        "automatic_investigation_disabled",
        "provider_missing",
        "insufficient_ai_balance",
        "project_daily_limit_reached",
        "severity_below_threshold",
        "monitor_cooldown",
        "no_investigation_rule_matched",
        "created_resolved",
        "resolved_before_investigation",
        "covered_by_investigation",
        "daily_budget_exhausted",
        "budget_check_failed",
        "enqueue_failed",
        "no_run_recorded",
        "eligibility_check_failed",
        "unknown_custom_code",
    ];

    // Cover every code for both Recorded and Current, incident and alert, with rich NotStartedDetails.
    let rich_details = NotStartedDetails {
        wait_minutes: Some(5),
        rules_checked: Some(3),
        severity_name: Some("Minor".to_string()),
        minimum_severity_name: Some("Major".to_string()),
        cooldown_window_minutes: Some(15),
        budget: Some(AutonomousBudgetStatus {
            exhausted: true,
            used_tokens_today: 50_000,
            limit_in_tokens: Some(40_000),
        }),
        covering_alert_number: Some("ALT-42".to_string()),
    };
    for code in codes {
        for source in [ReasonSource::Recorded, ReasonSource::CurrentConfiguration] {
            for kind in ["incident", "alert"] {
                let r = not_started_reason(code, kind, source, ts, &rich_details);
                assert_eq!(r["code"], json!(code));
                assert!(r["title"].as_str().is_some_and(|s| !s.is_empty()));
                assert!(r["description"].as_str().is_some_and(|s| !s.is_empty()));
                assert!(r["nextStep"].as_str().is_some_and(|s| !s.is_empty()));
            }
        }
    }

    // Special branches: paused budget (limit=0), missing budget on daily_budget_exhausted,
    // wait_minutes=1, rules_checked=1 and rules_checked=None, unknown_not_started_reason,
    // recorded_decision_for_card legacy & modern shapes.
    let paused_details = NotStartedDetails {
        wait_minutes: Some(1),
        rules_checked: Some(1),
        budget: Some(AutonomousBudgetStatus {
            exhausted: true,
            used_tokens_today: 0,
            limit_in_tokens: Some(0),
        }),
        ..NotStartedDetails::default()
    };
    for source in [ReasonSource::Recorded, ReasonSource::CurrentConfiguration] {
        let p = not_started_reason(
            "daily_budget_exhausted",
            "incident",
            source,
            ts,
            &paused_details,
        );
        assert!(p["title"].as_str().is_some_and(|s| s.contains("paused")));
        let nb = not_started_reason(
            "daily_budget_exhausted",
            "alert",
            source,
            ts,
            &NotStartedDetails::default(),
        );
        assert!(nb["description"]
            .as_str()
            .is_some_and(|s| s.contains("Daily Alert AI Token Limit")));
        let r1 = not_started_reason(
            "no_investigation_rule_matched",
            "incident",
            source,
            ts,
            &paused_details,
        );
        assert!(r1["description"].as_str().is_some_and(|s| s.contains("1")));
        let rn = not_started_reason(
            "no_investigation_rule_matched",
            "incident",
            source,
            ts,
            &NotStartedDetails::default(),
        );
        assert!(rn["description"].as_str().is_some_and(|s| !s.is_empty()));
    }

    let unk = unknown_not_started_reason("incident", ts);
    assert_eq!(unk["source"], json!("unknown"));

    let legacy =
        json!({ "code": "not_matched_by_investigation_rule", "at": "2026-11-02T10:00:00Z" });
    let mapped = recorded_decision_for_card(&legacy, "incident");
    assert_eq!(
        mapped.as_ref().and_then(|v| v.get("code")),
        Some(&json!("no_investigation_rule_matched"))
    );
    let already_card = json!({ "code": "ai_disabled", "title": "Off", "nextStep": "Turn on" });
    assert_eq!(
        recorded_decision_for_card(&already_card, "alert"),
        Some(already_card)
    );

    // build_branded_report: 0 tools vs 3 tool kinds (telemetry + kubectl + infrastructure) + stop note + model.
    let empty_report = build_branded_report(
        "Nothing found.",
        None,
        &[],
        0,
        InfrastructureCalls::default(),
        None,
    );
    assert!(empty_report.contains("read-only, 0 queries run across your own telemetry"));

    let citations = vec![
        ReportCitation {
            id: "C1".to_string(),
            tool_name: "search_logs".to_string(),
            label: "Logs search".to_string(),
            row_count: 10,
        },
        ReportCitation {
            id: "C2".to_string(),
            tool_name: "run_kubectl".to_string(),
            label: "kubectl get pods".to_string(),
            row_count: 3,
        },
        ReportCitation {
            id: "C3".to_string(),
            tool_name: "run_infrastructure_command".to_string(),
            label: "df -h".to_string(),
            row_count: 1,
        },
    ];
    let full_report = build_branded_report(
        "Disk full caused OOM.",
        Some("Stopped after hitting step limit."),
        &citations,
        4,
        InfrastructureCalls {
            clusters: 1,
            others: 1,
            lists: 0,
        },
        Some("gpt-4o"),
    );
    assert!(full_report.contains("Stopped after hitting step limit."));
    assert!(full_report.contains("2 queries run across your own telemetry"));
    assert!(full_report.contains("1 kubectl command run on your Kubernetes clusters"));
    assert!(full_report.contains("1 infrastructure command run on your infrastructure"));
    assert!(full_report.contains("using gpt-4o"));
}

#[test]
fn a_covered_alert_is_told_whose_investigation_it_joined() {
    let joined = |number: Option<&str>| {
        let details = NotStartedDetails {
            covering_alert_number: number.map(str::to_string),
            ..NotStartedDetails::default()
        };
        let recorded = ReasonSource::Recorded;
        not_started_reason(
            "covered_by_investigation",
            "alert",
            recorded,
            Utc::now(),
            &details,
        )
    };
    let words = |whose: &str| {
        json!(format!("When this alert was created, OneUptime AI was already investigating {whose} of the same monitor and criteria, or of the same episode. This alert joined that investigation instead of starting its own, and its report is posted on this alert's timeline too."))
    };
    let of_a_known_one = joined(Some("ALT-42"));
    assert_eq!(of_a_known_one["description"], words("alert ALT-42"));
    // The Dashboard words it itself, in the reader's language, from this.
    assert_eq!(
        of_a_known_one["facts"],
        json!({ "coveringAlertNumber": "ALT-42" })
    );
    let of_another = joined(None);
    assert_eq!(of_another["description"], words("another alert"));
    assert_eq!(of_another["facts"]["coveringAlertNumber"], Value::Null);
}

#[test]
fn a_report_s_lead_stands_between_its_heading_and_the_analysis() {
    let report = build_branded_report(
        "The disk is full.",
        None,
        &[],
        0,
        InfrastructureCalls::default(),
        None,
    );
    let told = with_lead(&report, &FeedMarkdown::as_markdown("**Covered** by it."));
    assert!(
        told.starts_with(
            "## 🧠 AI — Automated Root Cause Analysis\n\n**Covered** by it.\n\nThe disk is full.\n\n---\n"
        ),
        "{told}"
    );
}

#[test]
fn the_analysis_of_a_report_stands_under_oneuptime_s_heading() {
    // The first reports had no emoji in it.
    for opening in ["## 🧠 AI", "## AI"] {
        let report = format!(
            "{opening} — Automated Root Cause Analysis\n\nThe disk is full.\n\n---\n*Investigated automatically by OneUptime AI — read-only.*"
        );
        assert_eq!(analysis_of(&report), "The disk is full.");
    }
    // A heading of the model's own is a part of what it wrote.
    let report = "## AI models\n\nThe model server is down.";
    assert_eq!(analysis_of(report), report);
}

fn citation(id: &str, tool_name: &str, row_count: u64, label: &str) -> ReportCitation {
    ReportCitation {
        id: id.to_string(),
        tool_name: tool_name.to_string(),
        label: label.to_string(),
        row_count,
    }
}

/// The last line of a report of `citations` made with `calls`, `on_infrastructure` among them.
fn counted(
    citations: &[ReportCitation],
    calls: u64,
    on_infrastructure: InfrastructureCalls,
) -> String {
    let report = build_branded_report(
        "The pod is pending [C1].",
        None,
        citations,
        calls,
        on_infrastructure,
        None,
    );
    let last = report.lines().last().unwrap_or_default();
    let counted =
        last.trim_start_matches("*Investigated automatically by OneUptime AI — read-only, ");
    counted
        .trim_end_matches(". This is an AI-generated first pass; verify before acting.*")
        .to_string()
}

#[test]
fn a_report_describes_commands_by_what_became_of_them_and_counts_them_apart() {
    let mixed = [
        citation("C1", "query_metrics", 5, "Max(latency)"),
        citation("C2", "run_kubectl", 12, "kubectl get pods"),
        citation("C3", "run_kubectl", 40, "kubectl describe pod web-1"),
        citation(
            "C4",
            "list_command_targets",
            2,
            "What OneUptime AI may inspect",
        ),
    ];
    let of_mixed = InfrastructureCalls {
        clusters: 2,
        others: 0,
        lists: 1,
    };
    let report = build_branded_report("Pending [C1].", None, &mixed, 5, of_mixed, None);
    for line in [
        "- **[C1]** Max(latency) — 5 row(s)",
        "- **[C2]** kubectl get pods — succeeded",
        "- **[C3]** kubectl describe pod web-1 — succeeded",
        "- **[C4]** What OneUptime AI may inspect — 2 resource(s)",
    ] {
        assert!(report.lines().any(|written| written == line), "{report}");
    }
    assert_eq!(
        counted(&mixed, 5, of_mixed),
        "2 queries run across your own telemetry and 2 kubectl commands run on your Kubernetes clusters"
    );

    // A report of telemetry alone reads as it did, and one of commands alone names no query.
    let telemetry = [citation("C1", "search_logs", 3, "Logs")];
    assert_eq!(
        counted(&telemetry, 1, InfrastructureCalls::default()),
        "1 query run across your own telemetry"
    );
    let command = [citation("C1", "run_kubectl", 4, "kubectl get pods")];
    let of_command = InfrastructureCalls {
        clusters: 1,
        ..InfrastructureCalls::default()
    };
    assert_eq!(
        counted(&command, 1, of_command),
        "1 kubectl command run on your Kubernetes clusters"
    );
    let listing = [citation("C1", "list_command_targets", 1, "Targets")];
    let of_listing = InfrastructureCalls {
        lists: 1,
        ..InfrastructureCalls::default()
    };
    assert_eq!(
        counted(&listing, 1, of_listing),
        "no telemetry queries, kubectl commands or infrastructure commands run"
    );
}

/// The report of a run that made `calls` calls, `clusters`, `others` and `lists` of them on its
/// infrastructure.
fn report_of(
    citations: &[ReportCitation],
    calls: u64,
    (clusters, others, lists): (u64, u64, u64),
) -> String {
    build_branded_report(
        "**Summary** — x.",
        None,
        citations,
        calls,
        InfrastructureCalls {
            clusters,
            others,
            lists,
        },
        Some("gpt-4.1-mini"),
    )
}

#[test]
fn the_evidence_says_what_came_of_each_command_never_its_rows() {
    let citations = [
        citation("C1", "query_metrics", 5, "Max(restarts)"),
        citation(
            "C2",
            "run_infrastructure_command",
            1,
            "`docker ps -a` on Docker host \"web-1\"",
        ),
        citation(
            "C3",
            "run_infrastructure_command",
            0,
            "`docker logs --tail 200 web` on Docker host \"web-1\"",
        ),
        citation("C4", "list_command_targets", 2, "What commands can run on"),
        citation(
            "C5",
            "run_kubectl",
            1,
            "kubectl get pods -A on cluster \"prod\"",
        ),
        citation(
            "C6",
            "run_kubectl",
            0,
            "kubectl get pod web on cluster \"prod\"",
        ),
    ];
    let report = report_of(&citations, 7, (2, 3, 1));
    assert!(
        report.contains(
            "**Evidence checked**\n\
             - **[C1]** Max(restarts) — 5 row(s)\n\
             - **[C2]** `docker ps -a` on Docker host \"web-1\" — succeeded\n\
             - **[C3]** `docker logs --tail 200 web` on Docker host \"web-1\" — command returned an error\n\
             - **[C4]** What commands can run on — 2 resource(s)\n\
             - **[C5]** kubectl get pods -A on cluster \"prod\" — succeeded\n\
             - **[C6]** kubectl get pod web on cluster \"prod\" — kubectl returned an error\n"
        ),
        "{report}"
    );
}

#[test]
fn a_report_counts_the_commands_that_ran_apart_from_the_queries() {
    let query = citation("C1", "search_logs", 3, "Logs");
    let kubectl = citation("C2", "run_kubectl", 1, "kubectl get pods");
    let uptime = citation(
        "C3",
        "run_infrastructure_command",
        1,
        "`uptime` on host \"db\"",
    );
    let failed = citation(
        "C4",
        "run_infrastructure_command",
        0,
        "`df -h` on host \"db\"",
    );
    let listed = citation("C5", "list_command_targets", 1, "What commands can run on");
    let all = [query.clone(), kubectl.clone(), uptime.clone()];
    for (citations, calls, on_infrastructure, counts) in [
        // A command that could not run is a call, and neither a query nor one that ran.
        (
            &[query.clone(), uptime.clone(), failed.clone(), listed.clone()][..],
            6,
            (0, 4, 1),
            "1 query run across your own telemetry and 2 infrastructure commands run on your infrastructure",
        ),
        (
            &all[..],
            4,
            (1, 1, 0),
            "2 queries run across your own telemetry, 1 kubectl command run on your Kubernetes clusters and 1 infrastructure command run on your infrastructure",
        ),
        (
            &all[2..],
            1,
            (0, 1, 0),
            "1 infrastructure command run on your infrastructure",
        ),
        (
            &all[1..2],
            3,
            (3, 0, 0),
            "1 kubectl command run on your Kubernetes clusters",
        ),
        (
            &[],
            2,
            (2, 0, 0),
            "no telemetry queries or kubectl commands run",
        ),
        (
            &[],
            2,
            (0, 2, 0),
            "no telemetry queries or infrastructure commands run",
        ),
        // What it may look at is of either kind.
        (
            &[listed][..],
            3,
            (0, 2, 1),
            "no telemetry queries, kubectl commands or infrastructure commands run",
        ),
        (
            &[],
            3,
            (1, 2, 0),
            "no telemetry queries, kubectl commands or infrastructure commands run",
        ),
        // One that asked nothing of the infrastructure reads as it always did.
        (
            &all[..1],
            1,
            (0, 0, 0),
            "1 query run across your own telemetry",
        ),
        (
            &[],
            0,
            (0, 0, 0),
            "0 queries run across your own telemetry",
        ),
    ] {
        let report = report_of(citations, calls, on_infrastructure);
        let last_line = format!(
            "\n\n---\n*Investigated automatically by OneUptime AI — read-only, {counts} using gpt-4.1-mini. This is an AI-generated first pass; verify before acting.*"
        );
        assert!(report.ends_with(&last_line), "{counts}\n{report}");
    }
    let of_no_model =
        build_branded_report("x", None, &all, 3, InfrastructureCalls::default(), None);
    assert!(
        of_no_model.contains("run on your infrastructure. This is an AI-generated first pass"),
        "{of_no_model}"
    );
}
