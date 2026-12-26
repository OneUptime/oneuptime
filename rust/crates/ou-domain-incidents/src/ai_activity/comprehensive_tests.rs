use super::*;
use crate::ai_outcomes_data_security::DataSecurityOutcomeRows;
use crate::state::{
    AiActivityLogEntry, AiActivityStoreExtras, AiHeldPageRow, AiPreventiveInsightRow,
    AiPullRequestFixRow, AlertRecord, IncidentRecord, PrivacyScope,
};
use chrono::{Duration, TimeZone, Utc};
use serde_json::json;
use std::collections::{HashMap, HashSet};

fn all_access() -> AiActivityAccess {
    AiActivityAccess {
        can_read_incidents: true,
        can_read_alerts: true,
        can_read_fixes: true,
        can_read_commands: true,
        can_read_command_text: true,
        can_read_pages: true,
        can_read_pull_requests: true,
        can_read_models: true,
        can_read_preventive_insights: true,
        can_read_monitors: true,
        can_read_services: true,
        can_read_data_security_proposals: true,
        can_read_data_security_decisions: true,
        can_read_data_security_issues: true,
        can_read_code_repositories: true,
    }
}

struct SubjectSpec<'a> {
    kind: &'a str,
    id: &'a str,
    title: &'a str,
    number: Option<i64>,
    prefix: Option<&'a str>,
    created_at: DateTime<Utc>,
    monitors: &'a [&'a str],
    services: &'a [&'a str],
}

fn subject(spec: SubjectSpec<'_>) -> ReadableSubject {
    ReadableSubject {
        kind: spec.kind.to_string(),
        id: spec.id.to_lowercase(),
        title: spec.title.to_string(),
        number: spec.number,
        number_with_prefix: spec.prefix.map(str::to_string),
        created_at: spec.created_at,
        monitor_ids: spec.monitors.iter().map(|m| m.to_lowercase()).collect(),
        service_ids: spec.services.iter().map(|s| s.to_lowercase()).collect(),
    }
}

fn log_entry(
    id: &str,
    subject_kind: &str,
    subject_id: &str,
    kind: &str,
    created_at: DateTime<Utc>,
) -> AiActivityLogEntry {
    AiActivityLogEntry {
        id: id.to_string(),
        project_id: "proj-1".to_string(),
        subject_kind: subject_kind.to_string(),
        subject_id: subject_id.to_string(),
        kind: kind.to_string(),
        outcome: String::new(),
        model: "claude-sonnet-4".to_string(),
        summary: String::new(),
        created_at,
        ..AiActivityLogEntry::default()
    }
}

#[test]
fn readable_subject_helpers_and_classifiers_cover_all_variants() {
    ou_testkit::trace_everything();
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single();
    let Some(now) = now else {
        return;
    };
    let inc = IncidentRecord {
        id: "INC-UUID-1".to_string(),
        project_id: "proj-1".to_string(),
        title: "Database pool exhausted".to_string(),
        description: String::new(),
        current_incident_state_id: "st-1".to_string(),
        incident_severity_id: None,
        incident_number: 42,
        incident_number_with_prefix: "INC-42".to_string(),
        declared_at: None,
        created_at: now,
        root_cause: None,
        postmortem_note: String::new(),
        postmortem_attachment_ids: Vec::new(),
        monitor_ids: vec!["MON-A".to_string()],
        label_ids: Vec::new(),
        service_ids: vec!["SVC-A".to_string()],
        status_page_ids: Vec::new(),
        status_pages_notified_on_creation: Vec::new(),
        privacy: PrivacyScope::default(),
        is_visible_on_status_page: true,
    };
    let inc_subj = ReadableSubject::from_incident(&inc);
    assert_eq!(inc_subj.kind, "incident");
    assert_eq!(inc_subj.id, "inc-uuid-1");
    assert_eq!(inc_subj.monitor_ids, vec!["mon-a"]);
    assert_eq!(inc_subj.service_ids, vec!["svc-a"]);
    let wire = inc_subj.to_wire();
    assert_eq!(wire["number"], 42);
    assert_eq!(wire["numberWithPrefix"], "INC-42");

    let alert = AlertRecord {
        id: "ALT-UUID-1".to_string(),
        project_id: "proj-1".to_string(),
        title: "   ".to_string(),
        description: String::new(),
        current_alert_state_id: "st-1".to_string(),
        alert_severity_id: None,
        alert_number: 0,
        alert_number_with_prefix: " ".to_string(),
        created_at: now,
        monitor_id: Some("MON-B".to_string()),
        label_ids: Vec::new(),
        service_ids: vec!["SVC-B".to_string()],
        affected_resource_id: None,
        series_fingerprint: None,
        privacy: PrivacyScope::default(),
    };
    let alert_subj = ReadableSubject::from_alert(&alert);
    assert_eq!(alert_subj.kind, "alert");
    assert_eq!(alert_subj.number, None);
    assert_eq!(alert_subj.number_with_prefix, None);
    assert!(alert_subj.to_wire().get("title").is_none());

    // problem_key_for_subject: monitor with empty title, no monitor with title, no monitor with empty title
    assert_eq!(
        problem_key_for_subject(&alert_subj),
        ("monitor:mon-b".to_string(), "Untitled".to_string())
    );
    let title_only = subject(SubjectSpec {
        kind: "incident",
        id: "s-1",
        title: "Redis OOM",
        number: None,
        prefix: None,
        created_at: now,
        monitors: &[],
        services: &[],
    });
    assert_eq!(
        problem_key_for_subject(&title_only),
        ("title:redis oom".to_string(), "Redis OOM".to_string())
    );
    let untitled = subject(SubjectSpec {
        kind: "incident",
        id: "s-2",
        title: "  ",
        number: None,
        prefix: None,
        created_at: now,
        monitors: &[],
        services: &[],
    });
    assert_eq!(
        problem_key_for_subject(&untitled),
        ("subject:s-2".to_string(), "Untitled".to_string())
    );
    // As they leave the server, the keys name no monitor (`toPublicProblemKey`'s own answers).
    for (key, public) in [
        ("monitor:mon-b", "problem-88ed5c0e"),
        ("title:redis oom", "problem-cef93a11"),
        ("title:caf\u{e9} \u{1f680} down", "problem-168a1d23"),
    ] {
        assert_eq!(public_problem_key(key), public);
    }

    // clip_text & outcomes_clip_text (including UTF-16 surrogate pairs & JS whitespace)
    assert_eq!(clip_text("   ", 10), None);
    assert_eq!(clip_text("hello", 10).as_deref(), Some("hello"));
    assert_eq!(clip_text("abcdef", 4).as_deref(), Some("abcd"));
    assert_eq!(outcomes_clip_text("\u{00a0}  \u{3000}", 10), None);
    assert_eq!(
        outcomes_clip_text("  short  ", 10).as_deref(),
        Some("short")
    );
    assert_eq!(
        outcomes_clip_text("hello world ", 6).as_deref(),
        Some("hello…")
    );

    // canonical_log_kind
    assert_eq!(canonical_log_kind("investigation"), "Investigation");
    assert_eq!(canonical_log_kind("Fix"), "Fix");
    assert_eq!(canonical_log_kind("codeFix"), "FixTask");
    assert_eq!(canonical_log_kind("pullRequest"), "FixTask");
    assert_eq!(canonical_log_kind("COMMAND"), "Command");
    assert_eq!(canonical_log_kind("unknown"), "Investigation");

    // classify_root_cause_outcome precedence: human_verdict > auto_grade > outcome
    let mut e = log_entry("e1", "incident", "s1", "Investigation", now);
    e.human_verdict = Some("Confirmed".to_string());
    e.auto_grade = Some("Mismatch".to_string());
    assert_eq!(classify_root_cause_outcome(&e), Some("confirmed"));
    e.human_verdict = Some("Rejected".to_string());
    assert_eq!(classify_root_cause_outcome(&e), Some("wrong"));
    e.human_verdict = Some("unsure".to_string());
    assert_eq!(classify_root_cause_outcome(&e), None);
    e.human_verdict = None;
    e.auto_grade = Some("Match".to_string());
    assert_eq!(classify_root_cause_outcome(&e), Some("confirmed"));
    e.auto_grade = Some("Partial".to_string());
    assert_eq!(classify_root_cause_outcome(&e), Some("partial"));
    e.auto_grade = Some("Mismatch".to_string());
    assert_eq!(classify_root_cause_outcome(&e), Some("wrong"));
    e.auto_grade = Some("other".to_string());
    assert_eq!(classify_root_cause_outcome(&e), None);
    e.auto_grade = None;
    e.outcome = "confirmedRootCause".to_string();
    assert_eq!(classify_root_cause_outcome(&e), Some("confirmed"));
    e.outcome = "partial".to_string();
    assert_eq!(classify_root_cause_outcome(&e), Some("partial"));
    e.outcome = "wrong".to_string();
    assert_eq!(classify_root_cause_outcome(&e), Some("wrong"));
    e.outcome = "none".to_string();
    assert_eq!(classify_root_cause_outcome(&e), None);

    // classify_remediation_outcome, pull_request_outcome, page_outcome, run statuses, commands
    let mut fx = log_entry("f1", "incident", "s1", "Fix", now);
    fx.verification_status = Some("Verified".to_string());
    assert_eq!(classify_remediation_outcome(&fx), Some("verified"));
    fx.verification_status = Some("Failed".to_string());
    assert_eq!(classify_remediation_outcome(&fx), Some("failed"));
    fx.verification_status = Some("Pending".to_string());
    assert_eq!(classify_remediation_outcome(&fx), Some("pending"));
    fx.verification_status = Some("Skipped".to_string());
    assert_eq!(classify_remediation_outcome(&fx), Some("skipped"));
    fx.verification_status = None;
    fx.outcome = "unknown".to_string();
    assert_eq!(classify_remediation_outcome(&fx), None);

    for (raw, expected) in [
        ("verifiedFix", Some("verified")),
        ("regressed", Some("regressed")),
        ("watching", Some("watching")),
        ("awaiting_deploy", Some("awaitingDeploy")),
        ("unverifiable", Some("unverifiable")),
        ("other", None),
    ] {
        assert_eq!(classify_pull_request_outcome(raw), expected);
    }

    for (raw, expected) in [
        ("Resolved by AI", Some("resolvedByAi")),
        ("Recovered on its own", Some("recoveredOnItsOwn")),
        ("Handled by a person", Some("handledByPerson")),
        ("Handed off", Some("handedOff")),
        ("Hold time ran out", Some("holdTimeRanOut")),
        ("Page now pressed", Some("pageNowPressed")),
        ("Holding", Some("holding")),
        ("bogus", None),
    ] {
        assert_eq!(classify_page_outcome(raw), expected);
    }

    assert!(held_page_counts_as_avoided(&AiHeldPageRow {
        id: "h1".to_string(),
        subject_kind: None,
        subject_id: None,
        outcome: "ResolvedByAi".to_string(),
        created_at: now,
    }));
    assert!(!held_page_counts_as_avoided(&AiHeldPageRow {
        id: "h2".to_string(),
        subject_kind: None,
        subject_id: None,
        outcome: "Holding".to_string(),
        created_at: now,
    }));

    assert!(is_active_run_status("WaitingForApproval"));
    assert!(is_failed_run_status("TimedOut"));
    let mut cmd = log_entry("c1", "incident", "s1", "Command", now);
    cmd.status = Some("TimedOut".to_string());
    assert!(is_command_timed_out(&cmd));
    cmd.status = Some("Completed".to_string());
    cmd.exit_code = Some(137);
    assert!(is_command_failed(&cmd));
    cmd.exit_code = Some(0);
    cmd.error_message = Some("oom killed".to_string());
    assert!(is_command_failed(&cmd));
}

#[test]
fn build_logs_response_covers_all_kinds_hiding_filtering_tie_breaks_and_pagination() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single() else {
        return;
    };
    let s1 = subject(SubjectSpec {
        kind: "incident",
        id: "inc-1",
        title: "API 502s",
        number: Some(10),
        prefix: Some("INC-10"),
        created_at: now,
        monitors: &["mon-1"],
        services: &["svc-1"],
    });
    let mut subjects = HashMap::new();
    subjects.insert(("incident".to_string(), "inc-1".to_string()), s1);

    let mut inv = log_entry("00-inv", "incident", "inc-1", "Investigation", now);
    inv.completed_at = Some(now + Duration::seconds(5));
    inv.report_summary = Some("Report fallback summary".to_string());
    inv.human_verdict = Some("Confirmed".to_string());
    inv.auto_grade = Some("Match".to_string());

    let mut fix = log_entry("01-fix", "incident", "inc-1", "Fix", now);
    fix.outcome = "Approved".to_string();
    fix.summary = "Restart unhealthy deployment".to_string();
    fix.suggestion_type = Some("Runbook".to_string());
    fix.execution_mode = Some("FullAuto".to_string());
    fix.verification_status = Some("Verified".to_string());
    fix.runbook_name = Some("Restart Pod".to_string());
    fix.rule_name = Some("Auto-Restart Rule".to_string());

    let mut task = log_entry("02-task", "incident", "inc-1", "FixTask", now);
    task.completed_at = Some(now + Duration::seconds(10));
    task.task_number = Some(7);
    task.code_fix_task_type = Some("ExceptionFix".to_string());
    task.production_status = Some("Verified".to_string());
    task.production_check = Some("Exception".to_string());
    task.production_summary = Some("No errors for 24h".to_string());
    task.production_status_at = Some(now + Duration::hours(24));

    let mut cmd = log_entry("03-cmd", "incident", "inc-1", "Command", now);
    cmd.status = Some("Failed".to_string());
    cmd.summary = "kubectl rollout restart deploy/api".to_string();
    cmd.command_origin = Some("AiRemediation".to_string());
    cmd.exit_code = Some(1);
    cmd.error_message = Some("forbidden".to_string());

    // Wrong subject kind & unreadable subject id & after-before entry should be filtered out
    let wrong_kind = log_entry("04-alt", "alert", "inc-1", "Investigation", now);
    let unreadable = log_entry("05-unk", "incident", "inc-missing", "Investigation", now);
    let newer = log_entry(
        "06-new",
        "incident",
        "inc-1",
        "Investigation",
        now + Duration::seconds(1),
    );

    let all_logs = vec![
        cmd.clone(),
        task.clone(),
        fix.clone(),
        inv.clone(),
        wrong_kind,
        unreadable,
        newer,
    ];
    let resp = build_logs_response(
        "incident",
        &all_logs,
        &subjects,
        all_access(),
        Some(now + Duration::milliseconds(500)),
        None,
    );
    let entries = resp["entries"].as_array();
    let Some(entries) = entries else {
        return;
    };
    assert_eq!(entries.len(), 4);
    // Same millisecond tie-breaking: Investigation -> Fix -> FixTask -> Command
    assert_eq!(entries[0]["kind"], "Investigation");
    assert_eq!(entries[0]["reportSummary"], "Report fallback summary");
    assert_eq!(entries[0]["humanVerdict"], "Confirmed");
    assert_eq!(entries[0]["autoGrade"], "Match");
    assert_eq!(entries[1]["kind"], "Fix");
    assert_eq!(entries[1]["status"], "Approved");
    assert_eq!(entries[1]["runbookName"], "Restart Pod");
    assert_eq!(entries[1]["ruleName"], "Auto-Restart Rule");
    assert_eq!(entries[2]["kind"], "FixTask");
    assert_eq!(entries[2]["taskNumber"], 7);
    assert_eq!(entries[2]["production"]["check"], "Exception");
    assert_eq!(entries[3]["kind"], "Command");
    assert_eq!(entries[3]["exitCode"], 1);
    assert_eq!(entries[3]["errorMessage"], "forbidden");
    assert_eq!(resp["hiddenKinds"], json!([]));
    assert!(resp["nextBefore"].is_null());

    // Hidden kinds when caller lacks fix & command permissions + requested_kinds filtering
    let limited = AiActivityAccess {
        can_read_fixes: false,
        can_read_commands: false,
        ..all_access()
    };
    let hidden_resp = build_logs_response("incident", &all_logs, &subjects, limited, None, None);
    assert_eq!(hidden_resp["hiddenKinds"], json!(["Fix", "Command"]));
    // Whoever may read that a command ran, and not what it ran, is told that commands are hidden.
    let without_text = AiActivityAccess {
        can_read_command_text: false,
        ..all_access()
    };
    let without = build_logs_response("incident", &all_logs, &subjects, without_text, None, None);
    assert_eq!(without["hiddenKinds"], json!(["Command"]));
    let listed = without["entries"].as_array().into_iter().flatten();
    let kinds: Vec<&str> = listed.filter_map(|entry| entry["kind"].as_str()).collect();
    assert_eq!(kinds, ["Investigation", "Investigation", "Fix", "FixTask"]);
    let req_kinds = vec!["Investigation".to_string()];
    let inv_only = build_logs_response(
        "incident",
        &all_logs,
        &subjects,
        limited,
        None,
        Some(&req_kinds),
    );
    assert_eq!(inv_only["hiddenKinds"], json!([]));

    // Pagination over AI_LOGS_PAGE_SIZE (50) with millisecond tie extension at boundary
    let boundary_ts = now - Duration::seconds(100);
    let mut big_logs = Vec::new();
    for i in 0..49 {
        big_logs.push(log_entry(
            &format!("a-{i:03}"),
            "incident",
            "inc-1",
            "Investigation",
            now - Duration::seconds(i),
        ));
    }
    // Two entries sharing the exact 50th entry millisecond + 1 older entry
    big_logs.push(log_entry(
        "b-tie-1",
        "incident",
        "inc-1",
        "Investigation",
        boundary_ts,
    ));
    big_logs.push(log_entry(
        "b-tie-2",
        "incident",
        "inc-1",
        "Investigation",
        boundary_ts,
    ));
    big_logs.push(log_entry(
        "c-older",
        "incident",
        "inc-1",
        "Investigation",
        boundary_ts - Duration::seconds(5),
    ));
    let paged = build_logs_response("incident", &big_logs, &subjects, all_access(), None, None);
    assert_eq!(paged["entries"].as_array().map(Vec::len), Some(51));
    assert!(paged["nextBefore"].is_string());

    // Exact boundary tie reaching the end leaves nextBefore = null
    big_logs.pop();
    let paged_end = build_logs_response("incident", &big_logs, &subjects, all_access(), None, None);
    assert_eq!(paged_end["entries"].as_array().map(Vec::len), Some(51));
    assert!(paged_end["nextBefore"].is_null());
}

#[test]
fn build_insights_response_exercises_every_aggregation_hotspot_trend_and_insight_branch() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single() else {
        return;
    };
    // 4 subjects on mon-1 / svc-1 (3 recent, 1 previous -> triggers Critical RecurringProblem)
    // + 3 subjects on mon-2 / svc-2 (1 recent, 2 previous -> triggers Warning RecurringProblem)
    // + 1 uninvestigated subject with not_started_code
    let s1 = subject(SubjectSpec {
        kind: "incident",
        id: "s-1",
        title: "Checkout latency spike",
        number: Some(1),
        prefix: Some("INC-1"),
        created_at: now - Duration::days(1),
        monitors: &["mon-1"],
        services: &["svc-1"],
    });
    let s2 = subject(SubjectSpec {
        kind: "incident",
        id: "s-2",
        title: "Checkout latency spike",
        number: Some(2),
        prefix: Some("INC-2"),
        created_at: now - Duration::days(2),
        monitors: &["mon-1"],
        services: &["svc-1"],
    });
    let s3 = subject(SubjectSpec {
        kind: "incident",
        id: "s-3",
        title: "Checkout latency spike",
        number: Some(3),
        prefix: Some("INC-3"),
        created_at: now - Duration::days(3),
        monitors: &["mon-1"],
        services: &["svc-1"],
    });
    let s4 = subject(SubjectSpec {
        kind: "incident",
        id: "s-4",
        title: "Checkout latency spike",
        number: Some(4),
        prefix: Some("INC-4"),
        created_at: now - Duration::days(10),
        monitors: &["mon-1"],
        services: &["svc-1"],
    });
    let s5 = subject(SubjectSpec {
        kind: "incident",
        id: "s-5",
        title: "Worker queue backlog",
        number: Some(5),
        prefix: Some("INC-5"),
        created_at: now - Duration::days(2),
        monitors: &["mon-2"],
        services: &["svc-2"],
    });
    let s6 = subject(SubjectSpec {
        kind: "incident",
        id: "s-6",
        title: "Worker queue backlog",
        number: Some(6),
        prefix: Some("INC-6"),
        created_at: now - Duration::days(9),
        monitors: &["mon-2"],
        services: &["svc-2"],
    });
    let s7 = subject(SubjectSpec {
        kind: "incident",
        id: "s-7",
        title: "Worker queue backlog",
        number: Some(7),
        prefix: Some("INC-7"),
        created_at: now - Duration::days(11),
        monitors: &["mon-2"],
        services: &["svc-2"],
    });
    let s8 = subject(SubjectSpec {
        kind: "incident",
        id: "s-8",
        title: "Uninvestigated blip",
        number: Some(8),
        prefix: Some("INC-8"),
        created_at: now - Duration::days(1),
        monitors: &["mon-unmapped"],
        services: &["svc-unmapped"],
    });
    // An extra subject present in subjects_by_key but NOT in window_subjects to exercise the
    // `or_insert_with` fallback in `group_problems` for investigations.
    let s_extra = subject(SubjectSpec {
        kind: "incident",
        id: "s-extra",
        title: "Ad-hoc investigation",
        number: Some(9),
        prefix: Some("INC-9"),
        created_at: now - Duration::days(10),
        monitors: &[],
        services: &[],
    });

    let window_subjects = vec![
        s1.clone(),
        s2.clone(),
        s3.clone(),
        s4.clone(),
        s5.clone(),
        s6.clone(),
        s7.clone(),
        s8.clone(),
    ];
    let mut subjects_by_key = HashMap::new();
    for s in window_subjects.iter().chain(std::iter::once(&s_extra)) {
        subjects_by_key.insert(("incident".to_string(), s.id.clone()), s.clone());
    }

    let mut logs = Vec::new();
    // Investigations across statuses, verdicts, grades, tldr & report fallback, plus out-of-window
    let mut inv_done = log_entry(
        "inv-1",
        "incident",
        "s-1",
        "Investigation",
        now - Duration::days(1),
    );
    inv_done.status = Some("Completed".to_string());
    inv_done.summary = "DB connection pool saturated".to_string();
    inv_done.human_verdict = Some("Confirmed".to_string());
    inv_done.auto_grade = Some("Match".to_string());
    logs.push(inv_done);

    let mut inv_report = log_entry(
        "inv-2",
        "incident",
        "s-2",
        "Investigation",
        now - Duration::days(2),
    );
    inv_report.status = Some("Failed".to_string());
    inv_report.report_summary = Some("Report fallback text".to_string());
    inv_report.human_verdict = Some("Rejected".to_string());
    inv_report.auto_grade = Some("Partial".to_string());
    logs.push(inv_report);

    let mut inv_active = log_entry(
        "inv-3",
        "incident",
        "s-5",
        "Investigation",
        now - Duration::days(2),
    );
    inv_active.status = Some("Running".to_string());
    inv_active.auto_grade = Some("Mismatch".to_string());
    logs.push(inv_active);

    let mut inv_extra = log_entry(
        "inv-extra",
        "incident",
        "s-extra",
        "Investigation",
        now - Duration::days(1),
    );
    inv_extra.summary = "Found root cause outside window_subjects".to_string();
    logs.push(inv_extra);

    // Out-of-window & wrong-kind & missing-subject entries
    logs.push(log_entry(
        "inv-old",
        "incident",
        "s-1",
        "Investigation",
        now - Duration::days(45),
    ));
    logs.push(log_entry(
        "inv-alert",
        "alert",
        "s-1",
        "Investigation",
        now - Duration::days(1),
    ));
    logs.push(log_entry(
        "inv-missing",
        "incident",
        "does-not-exist",
        "Investigation",
        now - Duration::days(1),
    ));

    // Fixes across every status + approvedFrom + first_approved_by_user_id + verification outcomes
    let fix_specs = [
        ("fx-plan", "Planning", None, None, None),
        ("fx-wait", "Suggested", None, Some("reader-1"), None),
        ("fx-auto", "AutoExecuted", None, None, Some("Verified")),
        (
            "fx-dash",
            "Approved",
            Some("Dashboard"),
            None,
            Some("Failed"),
        ),
        ("fx-slack", "Approved", Some("Slack"), None, Some("Pending")),
        (
            "fx-teams",
            "Approved",
            Some("MicrosoftTeams"),
            None,
            Some("Verified"),
        ),
        ("fx-dismiss", "Dismissed", None, None, None),
        ("fx-nofix", "NoneApplicable", None, None, None),
    ];
    for (id, st, from, first_by, ver) in fix_specs {
        let mut fx = log_entry(id, "incident", "s-1", "Fix", now - Duration::days(1));
        fx.status = Some(st.to_string());
        fx.approved_from = from.map(str::to_string);
        fx.first_approved_by_user_id = first_by.map(str::to_string);
        fx.verification_status = ver.map(str::to_string);
        logs.push(fx);
    }

    // FixTasks across every status
    for (id, st) in [
        ("ft-1", "Completed"),
        ("ft-2", "NoFixFound"),
        ("ft-3", "Cancelled"),
        ("ft-4", "Queued"),
        ("ft-5", "Error"),
    ] {
        let mut ft = log_entry(id, "incident", "s-1", "FixTask", now - Duration::days(1));
        ft.status = Some(st.to_string());
        logs.push(ft);
    }

    // Commands: failed & timed out
    let mut cmd_fail = log_entry(
        "cmd-1",
        "incident",
        "s-1",
        "Command",
        now - Duration::hours(2),
    );
    cmd_fail.status = Some("Failed".to_string());
    cmd_fail.summary = "pg_stat_activity query".to_string();
    cmd_fail.exit_code = Some(2);
    cmd_fail.error_message = Some("permission denied".to_string());
    cmd_fail.command_origin = Some("AiInvestigation".to_string());
    logs.push(cmd_fail);

    let mut cmd_to = log_entry(
        "cmd-2",
        "incident",
        "s-1",
        "Command",
        now - Duration::hours(1),
    );
    cmd_to.status = Some("TimedOut".to_string());
    logs.push(cmd_to);

    let mut extras = AiActivityStoreExtras::default();
    extras.not_started_codes.insert(
        ("incident".to_string(), "s-8".to_string()),
        "no_ai_config".to_string(),
    );
    extras.preventive_insights.push(AiPreventiveInsightRow {
        id: "pi-1".to_string(),
        title: "Rising memory leak".to_string(),
        insight_type: "Anomaly".to_string(),
        severity: "High".to_string(),
        status: "Open".to_string(),
        last_seen_at: Some(now - Duration::hours(3)),
        occurrence_count: Some(5),
    });

    let monitor_names = HashMap::from([
        ("mon-1".to_string(), "Checkout API".to_string()),
        ("mon-2".to_string(), "Queue Worker".to_string()),
    ]);
    let service_names = HashMap::from([
        ("svc-1".to_string(), "Checkout Service".to_string()),
        ("svc-2".to_string(), "Worker Service".to_string()),
    ]);

    let readable_failed = HashSet::from(["cmd-1".to_string()]);
    let resp = build_insights_response(
        "incident",
        now,
        &window_subjects,
        &logs,
        &subjects_by_key,
        &monitor_names,
        &service_names,
        &extras,
        all_access(),
        &readable_failed,
        Some("READER-1"),
    );

    assert_eq!(resp["totals"]["completedInvestigations"], 2);
    assert_eq!(resp["totals"]["failedInvestigations"], 1);
    assert_eq!(resp["totals"]["activeInvestigations"], 1);
    assert_eq!(resp["totals"]["confirmedFindings"], 1);
    assert_eq!(resp["totals"]["rejectedFindings"], 2);
    assert_eq!(resp["totals"]["failedCommands"], 1);
    assert_eq!(resp["totals"]["timedOutCommands"], 1);
    assert_eq!(resp["coverage"]["investigatedSubjects"], 3);
    assert_eq!(
        resp["coverage"]["notInvestigated"][0]["code"],
        "no_ai_config"
    );
    assert_eq!(resp["fixOutcomes"]["planning"], 1);
    assert_eq!(resp["fixOutcomes"]["awaitingApproval"], 1);
    assert_eq!(resp["fixOutcomes"]["appliedAutomatically"], 1);
    assert_eq!(resp["fixOutcomes"]["appliedAfterApproval"], 3);
    assert_eq!(resp["fixOutcomes"]["dismissed"], 1);
    assert_eq!(resp["fixOutcomes"]["noFixFound"], 1);
    assert_eq!(resp["fixOutcomes"]["approvedFrom"]["dashboard"], 1);
    assert_eq!(resp["fixOutcomes"]["approvedFrom"]["slack"], 1);
    assert_eq!(resp["fixOutcomes"]["approvedFrom"]["microsoftTeams"], 1);
    assert_eq!(resp["fixTaskOutcomes"]["pullRequestsOpened"], 1);
    assert_eq!(resp["fixTaskOutcomes"]["noFixFound"], 1);
    assert_eq!(resp["fixTaskOutcomes"]["cancelled"], 1);
    assert_eq!(resp["fixTaskOutcomes"]["inProgress"], 1);
    assert_eq!(resp["fixTaskOutcomes"]["failed"], 1);
    assert_eq!(resp["monitors"].as_array().map(Vec::len), Some(2));
    assert_eq!(resp["services"].as_array().map(Vec::len), Some(2));
    assert_eq!(resp["preventiveInsights"].as_array().map(Vec::len), Some(1));
    assert_eq!(resp["failedCommandList"].as_array().map(Vec::len), Some(1));
    assert_eq!(resp["trend"].as_array().map(Vec::len), Some(30));

    let insights = resp["insights"].as_array();
    let Some(insights) = insights else {
        return;
    };
    let kinds: Vec<&str> = insights.iter().filter_map(|v| v["kind"].as_str()).collect();
    assert!(kinds.contains(&"RecurringProblem"));
    assert!(kinds.contains(&"FixesAwaitingApproval"));
    assert!(kinds.contains(&"FixesDidNotHelp"));
    assert!(kinds.contains(&"FixedAutomatically"));
    assert!(kinds.contains(&"NotInvestigated"));
    assert_eq!(insights[0]["tone"], "Critical");
    assert_eq!(insights[1]["tone"], "Warning");

    // Restricted access hides monitors, services, preventiveInsights, fixes, commands
    let restricted = AiActivityAccess {
        can_read_monitors: false,
        can_read_services: false,
        can_read_preventive_insights: false,
        can_read_fixes: false,
        can_read_commands: false,
        ..all_access()
    };
    let hidden = build_insights_response(
        "incident",
        now,
        &window_subjects,
        &logs,
        &subjects_by_key,
        &monitor_names,
        &service_names,
        &extras,
        restricted,
        &HashSet::new(),
        None,
    );
    assert_eq!(hidden["fixesHidden"], true);
    assert_eq!(hidden["monitors"], json!([]));
    assert_eq!(hidden["services"], json!([]));
    assert_eq!(hidden["preventiveInsights"], json!([]));
    // Every command is counted; how many failed counts only those the caller may read.
    assert_eq!(hidden["totals"]["commands"], 2);
    assert_eq!(hidden["totals"]["failedCommands"], 0);
    assert!(hidden.get("failedCommandList").is_none());

    // That a command failed, and why, without what it ran.
    let without_text = AiActivityAccess {
        can_read_command_text: false,
        ..all_access()
    };
    let without = build_insights_response(
        "incident",
        now,
        &window_subjects,
        &logs,
        &subjects_by_key,
        &monitor_names,
        &service_names,
        &extras,
        without_text,
        &readable_failed,
        None,
    );
    let mut expected = resp["failedCommandList"][0].clone();
    assert!(expected["command"].is_string(), "{expected}");
    if let Some(command) = expected.as_object_mut() {
        command.remove("command");
    }
    assert_eq!(without["failedCommandList"], json!([expected]));
}

#[test]
fn build_outcomes_and_records_cover_all_parts_models_changes_pr_fallback_and_permissions() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single() else {
        return;
    };
    let w_start = outcomes_window_start(now);
    assert!(is_in_outcomes_window(now, now));
    assert!(!is_in_outcomes_window(now, w_start - Duration::seconds(1)));
    assert_eq!(outcomes_week_index(w_start, w_start), Some(0));
    assert_eq!(
        outcomes_week_index(w_start, w_start + Duration::weeks(12)),
        None
    );

    let s1 = subject(SubjectSpec {
        kind: "incident",
        id: "inc-1",
        title: "DB deadlock",
        number: Some(1),
        prefix: Some("INC-1"),
        created_at: w_start + Duration::days(2),
        monitors: &[],
        services: &[],
    });
    let s2 = subject(SubjectSpec {
        kind: "alert",
        id: "alt-1",
        title: "CPU high",
        number: Some(2),
        prefix: Some("ALT-2"),
        created_at: w_start + Duration::weeks(2),
        monitors: &[],
        services: &[],
    });
    let mut subjects = HashMap::new();
    subjects.insert(("incident".to_string(), "inc-1".to_string()), s1);
    subjects.insert(("alert".to_string(), "alt-1".to_string()), s2);

    // Investigations across weeks with model changes, tie keeping previous model, empty model,
    // incomplete status, out-of-window, unreadable subject
    let mut inv_w0_a = log_entry(
        "inv-w0-a",
        "incident",
        "inc-1",
        "Investigation",
        w_start + Duration::days(1),
    );
    inv_w0_a.model = "model-a".to_string();
    inv_w0_a.human_verdict = Some("Confirmed".to_string());
    inv_w0_a.summary = "Found lock cycle".to_string();

    let mut inv_w1_tie_a = log_entry(
        "inv-w1-a",
        "incident",
        "inc-1",
        "Investigation",
        w_start + Duration::weeks(1) + Duration::days(1),
    );
    inv_w1_tie_a.model = "model-a".to_string();
    inv_w1_tie_a.auto_grade = Some("Partial".to_string());
    inv_w1_tie_a.report_summary = Some("Partial report summary".to_string());

    let mut inv_w1_tie_b = log_entry(
        "inv-w1-b",
        "alert",
        "alt-1",
        "Investigation",
        w_start + Duration::weeks(1) + Duration::days(2),
    );
    inv_w1_tie_b.model = "model-b".to_string();
    inv_w1_tie_b.auto_grade = Some("Mismatch".to_string());

    // Week 2: strictly switches to model-b (2 vs 0) -> triggers model_changes entry!
    let mut inv_w2_b1 = log_entry(
        "inv-w2-b1",
        "alert",
        "alt-1",
        "Investigation",
        w_start + Duration::weeks(2) + Duration::days(1),
    );
    inv_w2_b1.model = "model-b".to_string();
    inv_w2_b1.human_verdict = Some("Confirmed".to_string());

    let mut inv_w2_b2 = log_entry(
        "inv-w2-b2",
        "incident",
        "inc-1",
        "Investigation",
        w_start + Duration::weeks(2) + Duration::days(2),
    );
    inv_w2_b2.model = "".to_string(); // unknown model sorted last in ModelTally
    inv_w2_b2.human_verdict = Some("Confirmed".to_string());

    let mut inv_running = log_entry(
        "inv-run",
        "incident",
        "inc-1",
        "Investigation",
        w_start + Duration::weeks(2),
    );
    inv_running.status = Some("Running".to_string());

    // Remediation fixes covering verified, failed, pending, skipped
    let mut fx_ver = log_entry(
        "fx-1",
        "incident",
        "inc-1",
        "Fix",
        w_start + Duration::days(3),
    );
    fx_ver.verification_status = Some("Verified".to_string());
    fx_ver.runbook_name = Some("Pool Reset".to_string());
    fx_ver.suggestion_type = Some("Runbook".to_string());

    let mut fx_fail = log_entry(
        "fx-2",
        "alert",
        "alt-1",
        "Fix",
        w_start + Duration::weeks(2) + Duration::days(3),
    );
    fx_fail.verification_status = Some("Failed".to_string());

    let mut fx_pend = log_entry(
        "fx-3",
        "incident",
        "inc-1",
        "Fix",
        w_start + Duration::days(4),
    );
    fx_pend.verification_status = Some("Pending".to_string());

    let mut fx_skip = log_entry(
        "fx-4",
        "incident",
        "inc-1",
        "Fix",
        w_start + Duration::days(5),
    );
    fx_skip.verification_status = Some("Skipped".to_string());

    // FixTask log entries to exercise `collect_pull_request_fixes` fallback when extras.pull_request_fixes is empty
    let mut pr_log = log_entry(
        "pr-log-1",
        "incident",
        "inc-1",
        "FixTask",
        w_start + Duration::days(6),
    );
    pr_log.production_status = Some("Verified".to_string());
    pr_log.production_check = Some("Performance".to_string());
    pr_log.pull_request_number = Some(12);
    pr_log.pull_request_title = Some("Fix query index".to_string());
    pr_log.pull_request_url = Some("https://github.com/org/repo/pull/12".to_string());

    let logs = vec![
        inv_w0_a,
        inv_w1_tie_a,
        inv_w1_tie_b,
        inv_w2_b1,
        inv_w2_b2,
        inv_running,
        fx_ver,
        fx_fail,
        fx_pend,
        fx_skip,
        pr_log,
    ];

    // Held pages across all 7 outcomes + unreadable + out-of-window
    let mut extras = AiActivityStoreExtras::default();
    for (idx, outcome) in [
        "Resolved by AI",
        "Recovered on its own",
        "Handled by a person",
        "Handed off",
        "Hold time ran out",
        "Page now pressed",
        "Holding",
        "IgnoredOutcome",
    ]
    .into_iter()
    .enumerate()
    {
        extras.held_pages.push(AiHeldPageRow {
            id: format!("hp-{idx}"),
            subject_kind: Some("incident".to_string()),
            subject_id: Some("inc-1".to_string()),
            outcome: outcome.to_string(),
            created_at: w_start + Duration::days(1) + Duration::minutes(idx as i64),
        });
    }
    extras.held_pages.push(AiHeldPageRow {
        id: "hp-unreadable".to_string(),
        subject_kind: Some("incident".to_string()),
        subject_id: Some("nope".to_string()),
        outcome: "Resolved by AI".to_string(),
        created_at: w_start + Duration::days(1),
    });

    // First call with empty extras.pull_request_fixes -> exercises FixTask fallback!
    let fallback_out = build_outcomes_response(
        now,
        &logs,
        &subjects,
        &extras,
        all_access(),
        &DataSecurityOutcomeRows::default(),
    );
    assert_eq!(fallback_out["pullRequestFixes"]["verified"], 1);
    assert_eq!(
        fallback_out["pullRequestFixKinds"][0]["check"],
        "Performance"
    );
    assert_eq!(fallback_out["pages"]["resolvedByAi"], 1);
    assert_eq!(fallback_out["pages"]["holding"], 1);
    assert_eq!(fallback_out["remediationFixes"]["verified"], 1);
    assert_eq!(fallback_out["remediationFixes"]["failed"], 1);
    assert_eq!(fallback_out["remediationFixes"]["pending"], 1);
    assert_eq!(fallback_out["remediationFixes"]["skipped"], 1);
    assert_eq!(fallback_out["rootCauses"]["confirmed"], 3);
    assert_eq!(fallback_out["rootCauses"]["partial"], 1);
    assert_eq!(fallback_out["rootCauses"]["wrong"], 1);
    assert_eq!(fallback_out["rootCauses"]["judgedByPeople"], 3);
    assert_eq!(
        fallback_out["models"]["changes"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(fallback_out["models"]["changes"][0]["modelName"], "model-b");
    // Unknown model "" must be placed last in rootCauses tally
    let rc_models = fallback_out["models"]["rootCauses"].as_array();
    let Some(rc_models) = rc_models else {
        return;
    };
    assert_eq!(
        rc_models.last().and_then(|v| v["modelName"].as_str()),
        Some("")
    );

    // Now populate authoritative extras.pull_request_fixes across all 5 outcomes, subjectless PR,
    // non-web URL, and unreadable subject PR
    extras.pull_request_fixes = vec![
        AiPullRequestFixRow {
            id: "pr-1".to_string(),
            subject_kind: Some("incident".to_string()),
            subject_id: Some("inc-1".to_string()),
            production_status: "Verified".to_string(),
            production_check: Some("Recurrence".to_string()),
            pull_request_number: Some(101),
            pull_request_title: Some("Fix lock".to_string()),
            pull_request_url: Some("https://github.com/org/repo/pull/101".to_string()),
            created_at: w_start + Duration::days(5),
            fix_started_at: Some(w_start + Duration::days(4)),
        },
        AiPullRequestFixRow {
            id: "pr-2".to_string(),
            subject_kind: None,
            subject_id: None,
            production_status: "Regressed".to_string(),
            production_check: None, // defaults to "Exception"
            pull_request_number: Some(102),
            pull_request_title: Some("Fix NPE".to_string()),
            pull_request_url: Some("javascript:alert(1)".to_string()), // rejected by outcomes_web_url
            created_at: w_start + Duration::days(6),
            fix_started_at: None,
        },
        AiPullRequestFixRow {
            id: "pr-3".to_string(),
            subject_kind: None,
            subject_id: None,
            production_status: "Watching".to_string(),
            production_check: Some("Exception".to_string()),
            pull_request_number: None,
            pull_request_title: None,
            pull_request_url: None,
            created_at: w_start + Duration::days(7),
            fix_started_at: None,
        },
        AiPullRequestFixRow {
            id: "pr-4".to_string(),
            subject_kind: None,
            subject_id: None,
            production_status: "AwaitingDeploy".to_string(),
            production_check: Some("Telemetry".to_string()),
            pull_request_number: None,
            pull_request_title: None,
            pull_request_url: None,
            created_at: w_start + Duration::days(8),
            fix_started_at: None,
        },
        AiPullRequestFixRow {
            id: "pr-5".to_string(),
            subject_kind: None,
            subject_id: None,
            production_status: "Unverifiable".to_string(),
            production_check: Some("Telemetry".to_string()),
            pull_request_number: None,
            pull_request_title: None,
            pull_request_url: None,
            created_at: w_start + Duration::days(9),
            fix_started_at: None,
        },
        AiPullRequestFixRow {
            id: "pr-unreadable".to_string(),
            subject_kind: Some("incident".to_string()),
            subject_id: Some("secret-inc".to_string()),
            production_status: "Verified".to_string(),
            production_check: None,
            pull_request_number: None,
            pull_request_title: None,
            pull_request_url: None,
            created_at: w_start + Duration::days(9),
            fix_started_at: None,
        },
    ];

    let full_out = build_outcomes_response(
        now,
        &logs,
        &subjects,
        &extras,
        all_access(),
        &DataSecurityOutcomeRows::default(),
    );
    assert_eq!(full_out["pullRequestFixes"]["verified"], 1);
    assert_eq!(full_out["pullRequestFixes"]["regressed"], 1);
    assert_eq!(full_out["pullRequestFixes"]["watching"], 1);
    assert_eq!(full_out["pullRequestFixes"]["awaitingDeploy"], 1);
    assert_eq!(full_out["pullRequestFixes"]["unverifiable"], 1);

    // Denied permissions return Null sections
    let no_access = AiActivityAccess::default();
    let denied = build_outcomes_response(
        now,
        &logs,
        &subjects,
        &extras,
        no_access,
        &DataSecurityOutcomeRows::default(),
    );
    assert!(denied["pages"].is_null());
    assert!(denied["rootCauses"].is_null());
    assert!(denied["remediationFixes"].is_null());
    assert!(denied["pullRequestFixes"].is_null());
    assert!(denied["models"].is_null());

    // build_outcomes_records_response for every part + pagination + denied access
    let pages_rec = build_outcomes_records_response(
        "pages",
        "resolvedByAi",
        now,
        0,
        10,
        &logs,
        &subjects,
        &extras,
        all_access(),
    );
    assert_eq!(
        pages_rec.as_ref().map(|v| v["total"].as_u64()),
        Some(Some(1))
    );

    let fix_rec = build_outcomes_records_response(
        "remediationFixes",
        "verified",
        now,
        0,
        10,
        &logs,
        &subjects,
        &extras,
        all_access(),
    );
    assert_eq!(
        fix_rec
            .as_ref()
            .map(|v| v["records"][0]["runbookName"].as_str()),
        Some(Some("Pool Reset"))
    );

    let pr_rec = build_outcomes_records_response(
        "pullRequestFixes",
        "regressed",
        now,
        0,
        10,
        &logs,
        &subjects,
        &extras,
        all_access(),
    );
    assert!(pr_rec
        .as_ref()
        .and_then(|v| v["records"][0].get("pullRequestUrl"))
        .is_none());

    let pr_ver_rec = build_outcomes_records_response(
        "pullRequestFixes",
        "verified",
        now,
        0,
        10,
        &logs,
        &subjects,
        &extras,
        all_access(),
    );
    assert_eq!(
        pr_ver_rec
            .as_ref()
            .and_then(|v| v["records"][0]["pullRequestUrl"].as_str()),
        Some("https://github.com/org/repo/pull/101")
    );

    let rc_page1 = build_outcomes_records_response(
        "rootCauses",
        "confirmed",
        now,
        0,
        2,
        &logs,
        &subjects,
        &extras,
        all_access(),
    );
    assert_eq!(
        rc_page1.as_ref().map(|v| v["total"].as_u64()),
        Some(Some(3))
    );
    assert_eq!(
        rc_page1.as_ref().map(|v| v["nextSkip"].as_u64()),
        Some(Some(2))
    );

    let rc_partial = build_outcomes_records_response(
        "rootCauses",
        "partial",
        now,
        0,
        10,
        &logs,
        &subjects,
        &extras,
        all_access(),
    );
    assert_eq!(
        rc_partial
            .as_ref()
            .and_then(|v| v["records"][0]["summary"].as_str()),
        Some("Partial report summary")
    );

    assert!(build_outcomes_records_response(
        "unknownPart",
        "confirmed",
        now,
        0,
        10,
        &logs,
        &subjects,
        &extras,
        all_access(),
    )
    .is_none());
    assert!(build_outcomes_records_response(
        "pages",
        "resolvedByAi",
        now,
        0,
        10,
        &logs,
        &subjects,
        &extras,
        no_access,
    )
    .is_none());
}
