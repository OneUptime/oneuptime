//! Comprehensive unit tests driving `setup_health/model/{findings,chains_and_redaction,mod}.rs`
//! across every rule, edge case, redaction, dismissal, and formatting helper.

use super::*;
use crate::who_is_told::model::{BreakFix, Criteria, Declaration, OwnerKind, Person, Policy, Rule};
use serde_json::json;
use std::collections::{HashMap, HashSet};

fn base_now() -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or_default()
}

fn empty_facts() -> Facts {
    Facts {
        project_id: "proj-1".to_string(),
        now: base_now(),
        policies: Vec::new(),
        policy_ids_run_by_rules: HashSet::new(),
        chains: Vec::new(),
        channels: None,
        responders: Vec::new(),
        schedules: Vec::new(),
        balance: None,
        server_can_send_email: None,
        project_senders: Vec::new(),
        monitors: Vec::new(),
        status_pages: Vec::new(),
        status_page_domains: Vec::new(),
        dashboard_domains: Vec::new(),
        form_domains: Vec::new(),
        owners: None,
        workspaces: Vec::new(),
        broken_workspace_rules: Vec::new(),
        receives_telemetry: None,
        ingestion_keys: Vec::new(),
        fleet: None,
    }
}

fn make_break(kind: BreakKind) -> Break {
    Break {
        kind,
        message: String::new(),
        fix: BreakFix::MonitorCriteria,
        record_kind: None,
        policy_id: None,
        policy_name: None,
        level_order: None,
        user_id: None,
        user_name: None,
        problem: None,
        channel: None,
    }
}

#[test]
fn string_enums_parse_serialize_and_words_helpers_cover_every_variant() {
    ou_testkit::trace_everything();
    for &lvl in Level::ALL {
        assert_eq!(Level::parse(lvl.as_str()), Some(lvl));
        assert_eq!(serde_json::to_value(lvl).ok(), Some(json!(lvl.as_str())));
    }
    assert_eq!(Level::parse("unknown"), None);

    for &chk in Check::ALL {
        assert_eq!(Check::parse(chk.as_str()), Some(chk));
        assert_eq!(serde_json::to_value(chk).ok(), Some(json!(chk.as_str())));
    }
    assert_eq!(Check::parse("nope"), None);

    for &rk in RecordKind::ALL {
        assert_eq!(RecordKind::parse(rk.as_str()), Some(rk));
        assert_eq!(serde_json::to_value(rk).ok(), Some(json!(rk.as_str())));
    }
    assert_eq!(RecordKind::parse("nope"), None);

    for &fx in Fix::ALL {
        assert_eq!(Fix::parse(fx.as_str()), Some(fx));
        assert_eq!(serde_json::to_value(fx).ok(), Some(json!(fx.as_str())));
    }
    assert_eq!(Fix::parse("nope"), None);

    for &rr in ResponderReason::ALL {
        assert_eq!(ResponderReason::parse(rr.as_str()), Some(rr));
        assert!(!words_responder_cannot_be_paged(rr).is_empty());
    }
    for &os in OwnerSubject::ALL {
        assert_eq!(OwnerSubject::parse(os.as_str()), Some(os));
        assert!(!words_owner_not_emailed(os).is_empty());
    }
    for &sc in ServerChannel::ALL {
        assert_eq!(ServerChannel::parse(sc.as_str()), Some(sc));
        assert!(!words_server_cannot_send(sc).is_empty());
    }
    for &tf in TwilioFailing::ALL {
        assert_eq!(TwilioFailing::parse(tf.as_str()), Some(tf));
        assert!(!words_project_twilio_config_failing(tf).is_empty());
    }
    for &sr in ScheduleReason::ALL {
        assert_eq!(ScheduleReason::parse(sr.as_str()), Some(sr));
        assert!(!words_schedule_has_nobody_on_call(sr).is_empty());
    }
    for &mr in MonitorReason::ALL {
        assert_eq!(MonitorReason::parse(mr.as_str()), Some(mr));
        assert!(!words_monitor_not_checked(mr).is_empty());
    }
    for &cer in CertificateEndingReason::ALL {
        assert_eq!(CertificateEndingReason::parse(cer.as_str()), Some(cer));
        assert!(!words_status_page_domain_certificate_ending(cer).is_empty());
    }
    for &cr in CertificateReason::ALL {
        assert_eq!(CertificateReason::parse(cr.as_str()), Some(cr));
        for parent in [
            DomainParent::StatusPage,
            DomainParent::Dashboard,
            DomainParent::Form,
        ] {
            assert!(!words_domain_certificate_failed(parent, cr).is_empty());
        }
    }
    for &ek in EventKind::ALL {
        assert_eq!(EventKind::parse(ek.as_str()), Some(ek));
    }

    // Values overwrite & serialization, formatting & locale_compare helpers
    let vals = Values::one("a", "1").with("b", "2").with("a", "3");
    assert_eq!(vals.get("a"), Some("3"));
    assert_eq!(vals.get("b"), Some("2"));
    assert_eq!(vals.get("c"), None);
    assert_eq!(
        serde_json::to_value(&vals).ok(),
        Some(json!({"a": "3", "b": "2"}))
    );

    assert!(parse_moment("").is_none());
    assert!(parse_moment("not-a-date").is_none());
    assert!(parse_moment("2026-11-14T03:00:00.000Z").is_some());
    assert!(parse_moment("2026-11-14T03:00:00.123").is_some());
    assert_eq!(
        format_english_time("2026-11-14T03:00:00.000Z"),
        "2026-11-14 03:00 UTC"
    );
    assert_eq!(format_english_time("bad"), "bad");
    assert_eq!(format_english_usd(420), "$4.20");
    assert_eq!(format_english_usd(-50), "$0.00");
    assert_eq!(locale_compare(" ", "1"), Ordering::Less);
    assert_eq!(locale_compare("1", "a"), Ordering::Less);
    assert_eq!(locale_compare("a", "A"), Ordering::Less);
    assert_eq!(locale_compare("a", "a"), Ordering::Equal);
    assert_eq!(days_after(base_now(), 7), base_now() + Duration::days(7));
}

#[test]
fn responder_server_twilio_smtp_policy_schedule_and_low_balance_findings() {
    ou_testkit::trace_everything();
    let mut f = empty_facts();
    f.responders = vec![
        ResponderFact {
            user_id: "u1".to_string(),
            name: String::new(),
            is_not_reachable: true,
            reason: ResponderReason::NotAMember,
            is_missing_phone_method: true,
        },
        ResponderFact {
            user_id: "u2".to_string(),
            name: "Dana".to_string(),
            is_not_reachable: false,
            reason: ResponderReason::NoVerifiedMethod,
            is_missing_phone_method: true,
        },
        ResponderFact {
            user_id: "u3".to_string(),
            name: String::new(),
            is_not_reachable: false,
            reason: ResponderReason::NoVerifiedMethod,
            is_missing_phone_method: true,
        },
    ];
    let rf = responder_findings(&f);
    assert_eq!(rf.len(), 1);
    assert!(rf[0].sentence.contains("Someone"));
    assert_eq!(rf[0].reason, "not_a_member");

    let rpf = responder_phone_findings(&f);
    assert_eq!(rpf.len(), 2);
    assert!(rpf[0].sentence.contains("Dana"));
    assert!(rpf[1].sentence.contains("Someone"));

    // Server findings
    assert!(server_findings(&f).is_empty());
    f.server_can_send_email = Some(true);
    assert!(server_findings(&f).is_empty());
    f.server_can_send_email = Some(false);
    let sf = server_findings(&f);
    assert_eq!(sf.len(), 1);
    assert_eq!(sf[0].subject, "email");

    // Twilio words
    assert_eq!(
        twilio_words(Some("Bad auth."), Some("20003")),
        "Bad auth (Twilio error 20003)"
    );
    assert_eq!(
        twilio_words(Some("   "), Some("20003")),
        "Twilio error 20003"
    );
    assert_eq!(twilio_words(None, Some("30008")), "Twilio error 30008");
    assert_eq!(twilio_words(Some("Timeout "), None), "Timeout");
    assert_eq!(twilio_words(Some("Timeout"), Some("")), "Timeout");

    // Project senders (SMTP + Twilio variants + skipped empty)
    f.project_senders = vec![
        ProjectSenderFact {
            id: String::new(),
            name: "Skip".to_string(),
            kind: RecordKind::ProjectSmtpConfig,
            failing: String::new(),
            failing_since: "2026-11-14T03:00:00.000Z".to_string(),
            last_failure: None,
            error_code: None,
        },
        ProjectSenderFact {
            id: "smtp-1".to_string(),
            name: "Primary SMTP".to_string(),
            kind: RecordKind::ProjectSmtpConfig,
            failing: String::new(),
            failing_since: "2026-11-14T03:00:00.000Z".to_string(),
            last_failure: Some("535 auth failed".to_string()),
            error_code: None,
        },
        ProjectSenderFact {
            id: "tw-1".to_string(),
            name: "Twilio SMS".to_string(),
            kind: RecordKind::ProjectCallSMSConfig,
            failing: "sms".to_string(),
            failing_since: "2026-11-14T04:00:00.000Z".to_string(),
            last_failure: Some("Invalid from.".to_string()),
            error_code: Some("21606".to_string()),
        },
        ProjectSenderFact {
            id: "tw-2".to_string(),
            name: "Twilio Bad".to_string(),
            kind: RecordKind::ProjectCallSMSConfig,
            failing: "unknown_fallback".to_string(),
            failing_since: "2026-11-14T05:00:00.000Z".to_string(),
            last_failure: None,
            error_code: None,
        },
    ];
    let psf = project_sender_findings(&f);
    assert_eq!(psf.len(), 3);
    assert_eq!(psf[0].check, Check::ProjectSmtpConfigFailing);
    assert_eq!(psf[0].details.as_deref(), Some("535 auth failed"));
    assert_eq!(psf[1].check, Check::ProjectTwilioConfigFailing);
    assert_eq!(psf[1].reason, "sms");
    assert_eq!(
        psf[1].details.as_deref(),
        Some("Invalid from (Twilio error 21606)")
    );
    assert_eq!(psf[2].reason, "sms_and_calls");

    // Policy not run
    f.policies = vec![
        PolicyFact {
            id: "p1".to_string(),
            name: "Unused".to_string(),
        },
        PolicyFact {
            id: "p2".to_string(),
            name: "ByRule".to_string(),
        },
    ];
    f.policy_ids_run_by_rules.insert("p2".to_string());
    let pnrf = policy_not_run_findings(&f);
    assert_eq!(pnrf.len(), 1);
    assert_eq!(pnrf[0].record.id, "p1");

    // Schedules (None, GapAhead without time, GapAhead with time, NoRotations, NobodyNow)
    f.schedules = vec![
        ScheduleFact {
            id: "s0".to_string(),
            name: "Ok".to_string(),
            reason: None,
            gap_starts_at: None,
        },
        ScheduleFact {
            id: "s1".to_string(),
            name: "NoGapTs".to_string(),
            reason: Some(ScheduleReason::GapAhead),
            gap_starts_at: None,
        },
        ScheduleFact {
            id: "s2".to_string(),
            name: "GapSoon".to_string(),
            reason: Some(ScheduleReason::GapAhead),
            gap_starts_at: Some("2026-11-15T12:00:00.000Z".to_string()),
        },
        ScheduleFact {
            id: "s3".to_string(),
            name: "Empty".to_string(),
            reason: Some(ScheduleReason::NoRotations),
            gap_starts_at: None,
        },
    ];
    let schf = schedule_findings(&f);
    assert_eq!(schf.len(), 2);
    assert_eq!(schf[0].reason, "gap_ahead");
    assert!(schf[0].sentence.contains("2026-11-15 12:00 UTC"));
    assert_eq!(schf[1].reason, "no_rotations");

    // Low balance (none, auto-recharge on, zero, above threshold, no paid messages, triggers)
    assert!(low_balance_findings(&f).is_empty());
    f.balance = Some(BalanceFact {
        balance_in_usd_cents: 250,
        is_auto_recharge_on: true,
        low_balance_in_usd_cents: 500,
    });
    assert!(low_balance_findings(&f).is_empty());
    f.balance = Some(BalanceFact {
        balance_in_usd_cents: 0,
        is_auto_recharge_on: false,
        low_balance_in_usd_cents: 500,
    });
    assert!(low_balance_findings(&f).is_empty());
    f.balance = Some(BalanceFact {
        balance_in_usd_cents: 600,
        is_auto_recharge_on: false,
        low_balance_in_usd_cents: 500,
    });
    assert!(low_balance_findings(&f).is_empty());
    f.balance = Some(BalanceFact {
        balance_in_usd_cents: 250,
        is_auto_recharge_on: false,
        low_balance_in_usd_cents: 500,
    });
    assert!(low_balance_findings(&f).is_empty()); // no paid messages yet
    let mut paid_event = WhoIsToldEvent::new(WhoIsToldRecordKind::Incident);
    paid_event.policies = vec![Policy {
        id: "p1".to_string(),
        people: vec![Person {
            user_id: "u1".to_string(),
            channels: vec![Channel::Call],
            is_reachable: true,
            ..Person::default()
        }],
        ..Policy::default()
    }];
    f.chains = vec![WhoIsToldResult {
        monitor_id: "m1".to_string(),
        monitor_name: "API".to_string(),
        criteria: vec![Criteria {
            status_name: None,
            events: vec![paid_event],
        }],
        ..WhoIsToldResult::default()
    }];
    let lbf = low_balance_findings(&f);
    assert_eq!(lbf.len(), 1);
    assert_eq!(lbf[0].balance_in_usd_cents, Some(250));
    assert!(lbf[0].sentence.contains("$2.50"));
}

#[test]
fn monitor_status_page_domain_certificate_and_ending_findings() {
    ou_testkit::trace_everything();
    let mut f = empty_facts();
    let now = f.now;

    f.monitors = vec![
        MonitorFact {
            id: "m-no-probe".to_string(),
            name: "Checkout".to_string(),
            is_checked_by_probes: true,
            is_turned_off: false,
            updated_at: Some(now - Duration::days(2)),
            has_no_probe_on: true,
            are_all_probes_disconnected: false,
            is_telemetry_monitor: false,
            condition_without_query: None,
            watches: Vec::new(),
        },
        MonitorFact {
            id: "m-disc".to_string(),
            name: "Login".to_string(),
            is_checked_by_probes: true,
            is_turned_off: false,
            updated_at: Some(now - Duration::days(2)),
            has_no_probe_on: false,
            are_all_probes_disconnected: true,
            is_telemetry_monitor: false,
            condition_without_query: None,
            watches: Vec::new(),
        },
        MonitorFact {
            id: "m-healthy".to_string(),
            name: "Healthy".to_string(),
            is_checked_by_probes: true,
            is_turned_off: false,
            updated_at: Some(now),
            has_no_probe_on: false,
            are_all_probes_disconnected: false,
            is_telemetry_monitor: false,
            condition_without_query: None,
            watches: Vec::new(),
        },
        MonitorFact {
            id: "m-off-long".to_string(),
            name: "Legacy".to_string(),
            is_checked_by_probes: true,
            is_turned_off: true,
            updated_at: Some(now - Duration::days(35)),
            has_no_probe_on: true,
            are_all_probes_disconnected: false,
            is_telemetry_monitor: false,
            condition_without_query: None,
            watches: Vec::new(),
        },
        MonitorFact {
            id: "m-off-recent".to_string(),
            name: "Paused".to_string(),
            is_checked_by_probes: false,
            is_turned_off: true,
            updated_at: Some(now - Duration::days(5)),
            has_no_probe_on: false,
            are_all_probes_disconnected: false,
            is_telemetry_monitor: false,
            condition_without_query: None,
            watches: Vec::new(),
        },
    ];
    let mnc = monitor_not_checked_findings(&f);
    assert_eq!(mnc.len(), 2);
    assert_eq!(mnc[0].reason, "no_probe");
    assert_eq!(mnc[1].reason, "probes_disconnected");

    let mol = monitor_off_for_long_findings(&f);
    assert_eq!(mol.len(), 1);
    assert_eq!(mol[0].record.id, "m-off-long");

    // A condition whose query is gone, on a monitor that is on and on one that is off.
    let gone = ConditionWithoutQueryFact {
        criteria: "High error rate".to_string(),
        name: "b".to_string(),
        judged_by: "a".to_string(),
    };
    for monitor in &mut f.monitors {
        if ["m-no-probe", "m-off-long"].contains(&monitor.id.as_str()) {
            monitor.condition_without_query = Some(gone.clone());
        }
    }
    let without_query = monitor_condition_without_query_findings(&f);
    let said: Vec<(&str, Fix, &str)> = without_query
        .iter()
        .map(|finding| {
            (
                finding.record.id.as_str(),
                finding.fix,
                finding.sentence.as_str(),
            )
        })
        .collect();
    let sentence = r#"Checkout has no query or formula "b", which its criteria "High error rate" compares. It is judged by "a" instead."#;
    assert_eq!(said, [("m-no-probe", Fix::MonitorCriteria, sentence)]);

    // Status pages
    f.status_pages = vec![
        StatusPageFact {
            id: "sp1".to_string(),
            name: "Empty".to_string(),
            resource_count: 0,
        },
        StatusPageFact {
            id: "sp2".to_string(),
            name: "Shown".to_string(),
            resource_count: 3,
        },
    ];
    let spf = status_page_findings(&f);
    assert_eq!(spf.len(), 1);
    assert_eq!(spf[0].record.id, "sp1");

    // Domains (unverified across all 3 parents + grace period + verified)
    let make_domain = |parent: DomainParent, id: &str, domain: &str| DomainFact {
        parent,
        id: id.to_string(),
        full_domain: domain.to_string(),
        parent_id: format!("parent-{id}"),
        parent_name: format!("Parent {id}"),
        is_cname_verified: false,
        created_at: Some(now - Duration::hours(2)),
        is_custom_certificate: false,
        uploaded_certificate_expires_at: None,
        certificate: None,
        certificate_notice: None,
    };
    let domains = vec![
        make_domain(DomainParent::StatusPage, "d1", "status.example.com"),
        make_domain(DomainParent::Dashboard, "d2", "dash.example.com"),
        make_domain(DomainParent::Form, "d3", "form.example.com"),
        DomainFact {
            created_at: Some(now - Duration::minutes(10)),
            ..make_domain(DomainParent::StatusPage, "d-new", "new.example.com")
        },
    ];
    let dnv = domain_not_verified_findings(&f, &domains);
    assert_eq!(dnv.len(), 3);
    assert_eq!(dnv[0].check, Check::StatusPageDomainNotVerified);
    assert_eq!(dnv[1].check, Check::DashboardDomainNotVerified);
    assert_eq!(dnv[2].check, Check::FormDomainNotVerified);

    // Domain certificates (uploaded expired, uploaded expiring, uploaded far future, free expired, free valid, free order failed past grace, free order not failed, unverified)
    let cert_domains = vec![
        DomainFact {
            is_cname_verified: true,
            is_custom_certificate: true,
            uploaded_certificate_expires_at: Some(now - Duration::days(1)),
            ..make_domain(DomainParent::StatusPage, "c1", "up-exp.example.com")
        },
        DomainFact {
            is_cname_verified: true,
            is_custom_certificate: true,
            uploaded_certificate_expires_at: Some(now + Duration::days(10)),
            ..make_domain(DomainParent::Dashboard, "c2", "up-soon.example.com")
        },
        DomainFact {
            is_cname_verified: true,
            is_custom_certificate: true,
            uploaded_certificate_expires_at: Some(now + Duration::days(90)),
            ..make_domain(DomainParent::Form, "c3", "up-ok.example.com")
        },
        DomainFact {
            is_cname_verified: true,
            is_custom_certificate: false,
            certificate: Some(DomainCertificateFact {
                expires_at: Some(now - Duration::hours(1)),
                has_order_failed: false,
            }),
            ..make_domain(DomainParent::Form, "c4", "free-exp.example.com")
        },
        DomainFact {
            is_cname_verified: true,
            is_custom_certificate: false,
            certificate: Some(DomainCertificateFact {
                expires_at: None,
                has_order_failed: true,
            }),
            ..make_domain(DomainParent::StatusPage, "c5", "free-fail.example.com")
        },
        DomainFact {
            is_cname_verified: true,
            is_custom_certificate: false,
            certificate: Some(DomainCertificateFact {
                expires_at: None,
                has_order_failed: false,
            }),
            ..make_domain(DomainParent::StatusPage, "c6", "free-pending.example.com")
        },
        make_domain(DomainParent::StatusPage, "c7", "unverified.example.com"),
    ];
    let dcf = domain_certificate_findings(&f, &cert_domains);
    assert_eq!(dcf.len(), 4);
    assert_eq!(dcf[0].reason, "uploaded_expired");
    assert!(dcf[0].starts_at.is_some());
    assert_eq!(dcf[1].reason, "uploaded_expiring");
    assert_eq!(dcf[2].reason, "expired");
    assert_eq!(dcf[3].reason, "not_issued");

    // Status page domain certificate ending notices
    let future_iso = iso(now + Duration::days(5));
    let past_iso = iso(now - Duration::days(1));
    f.status_page_domains = vec![
        DomainFact {
            is_cname_verified: true,
            certificate: Some(DomainCertificateFact {
                expires_at: Some(now + Duration::days(5)),
                has_order_failed: false,
            }),
            certificate_notice: Some(DomainCertificateNoticeFact {
                reason: CertificateEndingReason::RenewalFailing,
                why: "DNS timeout.".to_string(),
                stops_working_at: future_iso.clone(),
            }),
            ..make_domain(DomainParent::StatusPage, "e1", "ending.example.com")
        },
        DomainFact {
            is_cname_verified: true,
            certificate_notice: Some(DomainCertificateNoticeFact {
                reason: CertificateEndingReason::CnameRemoved,
                why: "CNAME missing.".to_string(),
                stops_working_at: future_iso.clone(),
            }),
            ..make_domain(DomainParent::StatusPage, "e2", "cname.example.com")
        },
        // Skipped: custom cert, past date, invalid date, mismatched expiry
        DomainFact {
            is_custom_certificate: true,
            certificate_notice: Some(DomainCertificateNoticeFact {
                reason: CertificateEndingReason::RenewalFailing,
                why: "skip".to_string(),
                stops_working_at: future_iso.clone(),
            }),
            ..make_domain(DomainParent::StatusPage, "e3", "custom.example.com")
        },
        DomainFact {
            certificate_notice: Some(DomainCertificateNoticeFact {
                reason: CertificateEndingReason::RenewalFailing,
                why: "past".to_string(),
                stops_working_at: past_iso,
            }),
            ..make_domain(DomainParent::StatusPage, "e4", "past.example.com")
        },
        DomainFact {
            certificate_notice: Some(DomainCertificateNoticeFact {
                reason: CertificateEndingReason::RenewalFailing,
                why: "bad".to_string(),
                stops_working_at: "not-a-date".to_string(),
            }),
            ..make_domain(DomainParent::StatusPage, "e5", "bad.example.com")
        },
        DomainFact {
            certificate: Some(DomainCertificateFact {
                expires_at: Some(now + Duration::days(40)),
                has_order_failed: false,
            }),
            certificate_notice: Some(DomainCertificateNoticeFact {
                reason: CertificateEndingReason::RenewalFailing,
                why: "renewed".to_string(),
                stops_working_at: future_iso,
            }),
            ..make_domain(DomainParent::StatusPage, "e6", "renewed.example.com")
        },
    ];
    let ending = status_page_domain_certificate_ending_findings(&f);
    assert_eq!(ending.len(), 2);
    assert_eq!(ending[0].reason, "renewal_failing");
    assert_eq!(ending[1].reason, "cname_removed");
}

#[test]
fn owner_workspace_telemetry_ingestion_key_fleet_and_resource_watch_findings() {
    ou_testkit::trace_everything();
    let mut f = empty_facts();
    let now = parse_moment("2026-12-20T00:00:00.000Z").unwrap_or_else(base_now);
    f.now = now;

    // Owners
    assert!(owner_findings(&f).is_empty());
    f.owners = Some(OwnersFact {
        owner_count: 1,
        member_count: 1,
    });
    assert!(owner_findings(&f).is_empty());
    f.owners = Some(OwnersFact {
        owner_count: 1,
        member_count: 3,
    });
    assert_eq!(owner_findings(&f).len(), 1);

    // Workspaces & broken rules
    f.workspaces = vec![
        WorkspaceFact {
            workspace_type: "Slack".to_string(),
            workspace_name: "Acme Slack".to_string(),
            rule_count: 0,
            connection_id: Some("ws-slack".to_string()),
            broken_since: None,
            broken_reason: None,
        },
        WorkspaceFact {
            workspace_type: "MicrosoftTeams".to_string(),
            workspace_name: "Acme Teams".to_string(),
            rule_count: 0,
            connection_id: Some("ws-teams".to_string()),
            broken_since: Some("2026-12-18T10:00:00.000Z".to_string()),
            broken_reason: Some("token revoked".to_string()),
        },
    ];
    f.broken_workspace_rules = vec![
        WorkspaceRuleFact {
            id: String::new(),
            name: "Skip".to_string(),
            workspace_type: "Slack".to_string(),
            broken_since: "2026-12-19T10:00:00.000Z".to_string(),
            broken_reason: None,
        },
        WorkspaceRuleFact {
            id: "wr-1".to_string(),
            name: "Ops Channel".to_string(),
            workspace_type: "Slack".to_string(),
            broken_since: "2026-12-19T10:00:00.000Z".to_string(),
            broken_reason: Some("channel_archived".to_string()),
        },
        // Suppressed because Teams connection itself is broken
        WorkspaceRuleFact {
            id: "wr-2".to_string(),
            name: "Teams Rule".to_string(),
            workspace_type: "MicrosoftTeams".to_string(),
            broken_since: "2026-12-19T10:00:00.000Z".to_string(),
            broken_reason: Some("401".to_string()),
        },
        // Unknown workspace type
        WorkspaceRuleFact {
            id: "wr-3".to_string(),
            name: "Ghost".to_string(),
            workspace_type: "Discord".to_string(),
            broken_since: "2026-12-19T10:00:00.000Z".to_string(),
            broken_reason: None,
        },
    ];
    assert_eq!(workspace_findings(&f).len(), 1);
    let wbf = workspace_broken_findings(&f);
    assert_eq!(wbf.len(), 2);
    assert_eq!(wbf[0].check, Check::WorkspaceConnectionBroken);
    assert_eq!(wbf[1].check, Check::WorkspaceRuleChannelBroken);

    // Telemetry
    assert!(telemetry_findings(&f).is_empty());
    f.receives_telemetry = Some(true);
    assert_eq!(telemetry_findings(&f).len(), 1);
    f.monitors.push(MonitorFact {
        id: "m-tel".to_string(),
        name: "Logs".to_string(),
        is_checked_by_probes: false,
        is_turned_off: false,
        updated_at: None,
        has_no_probe_on: false,
        are_all_probes_disconnected: false,
        is_telemetry_monitor: true,
        condition_without_query: None,
        watches: vec![
            MonitorWatch {
                kind: RecordKind::Host,
                resource_id: "h-watched-id".to_string(),
                identifier: String::new(),
            },
            MonitorWatch {
                kind: RecordKind::DockerHost,
                resource_id: String::new(),
                identifier: "DOCKER-HOST-1".to_string(),
            },
        ],
    });
    assert!(telemetry_findings(&f).is_empty());

    // Ingestion keys
    f.receives_telemetry = Some(false);
    f.ingestion_keys = vec![
        // Post Nov-16-2026, older than 7 days -> unused!
        IngestionKeyFact {
            id: "k1".to_string(),
            name: "New Unused".to_string(),
            created_at: parse_moment("2026-12-01T00:00:00.000Z"),
            last_used_at: None,
            is_disabled: false,
            expires_at: Some(now + Duration::days(30)),
        },
        // Between Sep-04-2026 and Nov-16-2026, receives_no_telemetry == true -> unused!
        IngestionKeyFact {
            id: "k2".to_string(),
            name: "Http Era Unused".to_string(),
            created_at: parse_moment("2026-10-01T00:00:00.000Z"),
            last_used_at: None,
            is_disabled: false,
            expires_at: None,
        },
        // Disabled / used / expired / too young / no created_at -> all skipped
        IngestionKeyFact {
            id: "k3".to_string(),
            name: "Disabled".to_string(),
            created_at: parse_moment("2026-12-01T00:00:00.000Z"),
            last_used_at: None,
            is_disabled: true,
            expires_at: None,
        },
        IngestionKeyFact {
            id: "k4".to_string(),
            name: "Used".to_string(),
            created_at: parse_moment("2026-12-01T00:00:00.000Z"),
            last_used_at: Some(now - Duration::days(1)),
            is_disabled: false,
            expires_at: None,
        },
        IngestionKeyFact {
            id: "k5".to_string(),
            name: "Expired".to_string(),
            created_at: parse_moment("2026-12-01T00:00:00.000Z"),
            last_used_at: None,
            is_disabled: false,
            expires_at: Some(now - Duration::days(1)),
        },
        IngestionKeyFact {
            id: "k6".to_string(),
            name: "Young".to_string(),
            created_at: Some(now - Duration::days(2)),
            last_used_at: None,
            is_disabled: false,
            expires_at: None,
        },
        IngestionKeyFact {
            id: "k7".to_string(),
            name: "NoDate".to_string(),
            created_at: None,
            last_used_at: None,
            is_disabled: false,
            expires_at: None,
        },
    ];
    let ikf = ingestion_key_findings(&f);
    assert_eq!(ikf.len(), 2);
    assert_eq!(ikf[0].record.id, "k1");
    assert_eq!(ikf[1].record.id, "k2");

    // Version helpers
    assert!(!is_agent_outdated("not-semver", "18.8.0", &[]));
    assert!(!is_agent_outdated(
        "1.0.0",
        "18.8.0",
        ONEUPTIME_FLEET_PLACEHOLDER_VERSIONS
    ));
    assert!(!is_agent_outdated("18.0.0", "18.8.0-rc.1", &[]));
    assert!(is_agent_outdated("18.7.0", "18.8.0", &[]));
    assert_eq!(
        outdated_probe_server_release("18.0.0", None, "18.8.0-beta.1"),
        None
    );
    assert_eq!(outdated_probe_server_release("0.9.0", None, "1.0.0"), None);
    assert_eq!(
        outdated_probe_server_release("", Some(now), "18.8.0"),
        Some("18.8.0".to_string())
    );
    assert_eq!(outdated_probe_server_release("", None, "18.8.0"), None);
    assert_eq!(
        outdated_probe_server_release("18.7.0", None, "18.8.0"),
        Some("18.8.0".to_string())
    );
    assert_eq!(
        outdated_probe_server_release("18.8.0", None, "18.8.0"),
        None
    );

    // Fleet findings (probes, runners, hosts, k8s, docker, connections) + resource_not_watched
    assert!(fleet_findings(&f).is_empty());
    assert!(resource_not_watched_findings(&f).is_empty());
    f.fleet = Some(FleetFacts {
        server_version: Some("18.8.0".to_string()),
        host_collector_latest_version: Some("0.167.0".to_string()),
        probes: vec![
            ProbeFact {
                id: String::new(),
                name: "Skip".to_string(),
                is_disconnected: true,
                reported_version: None,
                last_alive: None,
            },
            ProbeFact {
                id: "pr-1".to_string(),
                name: "US-East".to_string(),
                is_disconnected: true,
                reported_version: Some("18.7.0".to_string()),
                last_alive: Some(now - Duration::hours(2)),
            },
            ProbeFact {
                id: "pr-2".to_string(),
                name: "EU".to_string(),
                is_disconnected: false,
                reported_version: None,
                last_alive: Some(now),
            },
        ],
        runners: vec![
            RunnerFact {
                id: String::new(),
                name: "Skip".to_string(),
                is_disconnected: true,
                agent_version: None,
            },
            RunnerFact {
                id: "rn-1".to_string(),
                name: "Runner-1".to_string(),
                is_disconnected: true,
                agent_version: Some("18.6.0".to_string()),
            },
            RunnerFact {
                id: "rn-2".to_string(),
                name: "Runner-2".to_string(),
                is_disconnected: false,
                agent_version: None,
            },
        ],
        resources: vec![
            CollectorResourceFact {
                id: String::new(),
                name: "Skip".to_string(),
                kind: RecordKind::Host,
                is_disconnected: true,
                agent_version: None,
                identifier: None,
            },
            CollectorResourceFact {
                id: "h-disc".to_string(),
                name: "web-01".to_string(),
                kind: RecordKind::Host,
                is_disconnected: true,
                agent_version: Some("0.150.0".to_string()),
                identifier: Some("web-01".to_string()),
            },
            CollectorResourceFact {
                id: "h-watched-id".to_string(),
                name: "web-02".to_string(),
                kind: RecordKind::Host,
                is_disconnected: false,
                agent_version: Some("0.167.0".to_string()),
                identifier: Some("web-02".to_string()),
            },
            CollectorResourceFact {
                id: "h-unwatched".to_string(),
                name: String::new(),
                kind: RecordKind::Host,
                is_disconnected: false,
                agent_version: None,
                identifier: Some("web-03.internal".to_string()),
            },
            CollectorResourceFact {
                id: "k8s-1".to_string(),
                name: "prod-eks".to_string(),
                kind: RecordKind::KubernetesCluster,
                is_disconnected: true,
                agent_version: Some("18.5.0".to_string()),
                identifier: Some("prod-eks".to_string()),
            },
            CollectorResourceFact {
                id: "k8s-2".to_string(),
                name: "stage-eks".to_string(),
                kind: RecordKind::KubernetesCluster,
                is_disconnected: false,
                agent_version: Some("1.0.0".to_string()),
                identifier: Some("stage-eks".to_string()),
            },
            CollectorResourceFact {
                id: "dk-1".to_string(),
                name: "docker-a".to_string(),
                kind: RecordKind::DockerHost,
                is_disconnected: true,
                agent_version: Some("18.5.0".to_string()),
                identifier: Some("docker-a".to_string()),
            },
            CollectorResourceFact {
                id: "dk-watched".to_string(),
                name: "docker-b".to_string(),
                kind: RecordKind::DockerHost,
                is_disconnected: false,
                agent_version: None,
                identifier: Some("docker-host-1".to_string()),
            },
            CollectorResourceFact {
                id: "dk-unwatched".to_string(),
                name: "docker-c".to_string(),
                kind: RecordKind::DockerHost,
                is_disconnected: false,
                agent_version: None,
                identifier: Some("docker-c".to_string()),
            },
            CollectorResourceFact {
                id: "other-1".to_string(),
                name: "Ignored".to_string(),
                kind: RecordKind::Monitor,
                is_disconnected: true,
                agent_version: None,
                identifier: None,
            },
        ],
        connections: vec![
            ConnectionFact {
                id: "cc-1".to_string(),
                name: "AWS Prod".to_string(),
                kind: RecordKind::CloudConnection,
                is_enabled: true,
                last_error: Some("AccessDenied".to_string()),
            },
            ConnectionFact {
                id: "sc-1".to_string(),
                name: "CrowdStrike".to_string(),
                kind: RecordKind::SecurityEventConnection,
                is_enabled: true,
                last_error: Some("401".to_string()),
            },
            ConnectionFact {
                id: "sd-1".to_string(),
                name: "Splunk".to_string(),
                kind: RecordKind::SecurityEventDestination,
                is_enabled: true,
                last_error: Some("Splunk refused 1 event".to_string()),
            },
            ConnectionFact {
                id: "dc-1".to_string(),
                name: "Snowflake".to_string(),
                kind: RecordKind::DataBiConnection,
                is_enabled: true,
                last_error: Some("timeout".to_string()),
            },
            ConnectionFact {
                id: "cc-off".to_string(),
                name: "Disabled".to_string(),
                kind: RecordKind::CloudConnection,
                is_enabled: false,
                last_error: Some("err".to_string()),
            },
            ConnectionFact {
                id: "other-conn".to_string(),
                name: "Other".to_string(),
                kind: RecordKind::Project,
                is_enabled: true,
                last_error: Some("err".to_string()),
            },
        ],
    });
    let ff = fleet_findings(&f);
    assert!(ff.iter().any(|x| x.check == Check::ProbeDisconnected));
    assert!(ff.iter().any(|x| x.check == Check::ProbeOutdated));
    assert!(ff.iter().any(|x| x.check == Check::RunnerDisconnected));
    assert!(ff.iter().any(|x| x.check == Check::RunnerOutdated));
    assert!(ff.iter().any(|x| x.check == Check::HostDisconnected));
    assert!(ff
        .iter()
        .any(|x| x.check == Check::KubernetesClusterDisconnected));
    assert!(ff.iter().any(|x| x.check == Check::DockerHostDisconnected));
    assert!(ff.iter().any(|x| x.check == Check::AgentOutdated));
    assert!(ff.iter().any(|x| x.check == Check::CloudConnectionFailed));
    assert!(ff
        .iter()
        .any(|x| x.check == Check::SecurityEventConnectionFailed));
    let destinations: Vec<&str> = ff
        .iter()
        .filter(|x| x.check == Check::SecurityEventDestinationFailed)
        .map(|x| x.sentence.as_str())
        .collect();
    assert_eq!(
        destinations,
        ["SIEM destination Splunk does not get every security event."]
    );
    assert!(ff.iter().any(|x| x.check == Check::DataConnectionFailed));

    // Wildcard watch coverage check
    let wild_watch = MonitorWatch {
        kind: RecordKind::Host,
        resource_id: String::new(),
        identifier: String::new(),
    };
    assert!(does_watch_cover(
        &wild_watch,
        &f.fleet
            .as_ref()
            .map(|fl| fl.resources[1].clone())
            .unwrap_or(CollectorResourceFact {
                id: String::new(),
                name: String::new(),
                kind: RecordKind::Host,
                is_disconnected: false,
                agent_version: None,
                identifier: None,
            })
    ));
    assert!(!does_watch_cover(
        &wild_watch,
        &CollectorResourceFact {
            id: "k".to_string(),
            name: "k".to_string(),
            kind: RecordKind::KubernetesCluster,
            is_disconnected: false,
            agent_version: None,
            identifier: None,
        }
    ));

    let rnw = resource_not_watched_findings(&f);
    assert_eq!(rnw.len(), 3);
    assert!(rnw
        .iter()
        .any(|x| x.check == Check::HostNotWatched && x.record.name == "web-03.internal"));
    assert!(rnw
        .iter()
        .any(|x| x.check == Check::KubernetesClusterNotWatched));
    assert!(rnw.iter().any(|x| x.check == Check::DockerHostNotWatched));
}

#[test]
fn chains_dedup_dismissals_counts_redaction_and_record_filtering() {
    ou_testkit::trace_everything();
    let mut f = empty_facts();
    f.policies = vec![PolicyFact {
        id: "p1".to_string(),
        name: "Primary".to_string(),
    }];
    let declared_inc = WhoIsToldEvent {
        is_private: true,
        owners_not_reached: vec![
            OwnerNotReached {
                kind: OwnerKind::User,
                id: "u-ext".to_string(),
                name: String::new(),
                problem: OwnerProblem::NotInProject,
                added_by: OwnerAddedBy::Criteria,
                rule: None,
                network_device_id: None,
            },
            OwnerNotReached {
                kind: OwnerKind::User,
                id: "u-nd".to_string(),
                name: String::new(),
                problem: OwnerProblem::NotInProject,
                added_by: OwnerAddedBy::NetworkDevice,
                rule: None,
                network_device_id: Some("nd-1".to_string()),
            },
            OwnerNotReached {
                kind: OwnerKind::Team,
                id: "t-or".to_string(),
                name: String::new(),
                problem: OwnerProblem::TeamOfAnotherProject,
                added_by: OwnerAddedBy::OwnerRule,
                rule: Some(Rule {
                    id: "or-inc".to_string(),
                    name: "Inc Owners".to_string(),
                }),
                network_device_id: None,
            },
        ],
        ..WhoIsToldEvent::new(WhoIsToldRecordKind::Incident)
    };
    let mut alert_ev = WhoIsToldEvent::new(WhoIsToldRecordKind::Alert);
    alert_ev.declares = Some(Declaration {
        rule: Rule {
            id: "air-1".to_string(),
            name: "Auto Inc".to_string(),
        },
        incident: Box::new(declared_inc),
    });

    f.chains = vec![
        WhoIsToldResult {
            monitor_id: "m1".to_string(),
            monitor_name: "API".to_string(),
            criteria: vec![Criteria {
                status_name: None,
                events: vec![alert_ev],
            }],
            breaks: vec![
                make_break(BreakKind::OnlyIncidentsHaveRules),
                Break {
                    policy_id: Some("p1".to_string()),
                    ..make_break(BreakKind::PolicyReachesNobody)
                },
                Break {
                    policy_id: Some("p1".to_string()),
                    ..make_break(BreakKind::PolicyBrokenRepeatLoop)
                },
                make_break(BreakKind::NoBalance),
                Break {
                    channel: Some(BreakChannel::Server(WhoIsToldServerChannel::Call)),
                    ..make_break(BreakKind::ServerCannotSend)
                },
                Break {
                    user_id: Some("u1".to_string()),
                    user_name: Some("Ana".to_string()),
                    problem: Some(PersonProblem::OptedOut),
                    ..make_break(BreakKind::PersonUnreachable)
                },
                Break {
                    user_id: Some("u2".to_string()),
                    user_name: Some("Ben".to_string()),
                    problem: Some(PersonProblem::NoRuleNoFallback),
                    ..make_break(BreakKind::PersonUnreachable)
                },
                Break {
                    user_id: Some("u3".to_string()),
                    user_name: Some("Cy".to_string()),
                    problem: Some(PersonProblem::PagesNotDelivered),
                    ..make_break(BreakKind::PersonUnreachable)
                },
            ],
            ..WhoIsToldResult::default()
        },
        // Second chain with the same responder u1 having a WORSE reason + another monitor to merge `related`
        WhoIsToldResult {
            monitor_id: "m2".to_string(),
            monitor_name: "Web".to_string(),
            breaks: vec![
                Break {
                    policy_id: Some("p1".to_string()),
                    ..make_break(BreakKind::PolicyReachesNobody)
                },
                Break {
                    user_id: Some("u1".to_string()),
                    user_name: Some("Ana".to_string()),
                    problem: Some(PersonProblem::NoVerifiedMethod),
                    policy_id: Some("p1".to_string()),
                    ..make_break(BreakKind::PersonUnreachable)
                },
            ],
            ..WhoIsToldResult::default()
        },
    ];
    f.responders = vec![ResponderFact {
        user_id: "u1".to_string(),
        name: "Ana".to_string(),
        is_not_reachable: true,
        reason: ResponderReason::NotAMember,
        is_missing_phone_method: false,
    }];
    f.status_page_domains = vec![DomainFact {
        parent: DomainParent::StatusPage,
        id: "spd-1".to_string(),
        full_domain: "status.acme.io".to_string(),
        parent_id: "sp-1".to_string(),
        parent_name: "Acme Status".to_string(),
        is_cname_verified: false,
        created_at: None,
        is_custom_certificate: false,
        uploaded_certificate_expires_at: None,
        certificate: None,
        certificate_notice: None,
    }];
    f.dashboard_domains = vec![DomainFact {
        parent: DomainParent::Dashboard,
        id: "dd-1".to_string(),
        full_domain: "dash.acme.io".to_string(),
        parent_id: "dash-1".to_string(),
        parent_name: "Acme Dash".to_string(),
        is_cname_verified: false,
        created_at: None,
        is_custom_certificate: false,
        uploaded_certificate_expires_at: None,
        certificate: None,
        certificate_notice: None,
    }];
    f.form_domains = vec![DomainFact {
        parent: DomainParent::Form,
        id: "fd-1".to_string(),
        full_domain: "form.acme.io".to_string(),
        parent_id: "form-1".to_string(),
        parent_name: "Acme Form".to_string(),
        is_cname_verified: false,
        created_at: None,
        is_custom_certificate: false,
        uploaded_certificate_expires_at: None,
        certificate: None,
        certificate_notice: None,
    }];
    f.project_senders = vec![ProjectSenderFact {
        id: "smtp-1".to_string(),
        name: "Mail".to_string(),
        kind: RecordKind::ProjectSmtpConfig,
        failing: String::new(),
        failing_since: "2026-11-14T03:00:00.000Z".to_string(),
        last_failure: Some("secret smtp detail".to_string()),
        error_code: None,
    }];

    // facts_for_reader hides declared private incident
    let hidden_facts = facts_for_reader(&f, &|ev| ev.is_private);
    assert!(hidden_facts.is_some());

    let all = get_setup_health_findings(&f);
    // Deduplication kept worst reason (NotAMember) for u1 and merged both monitors on p1
    let u1_finding = all
        .iter()
        .find(|x| x.check == Check::ResponderCannotBePaged && x.record.id == "u1");
    assert_eq!(u1_finding.map(|x| x.reason.as_str()), Some("not_a_member"));
    let p1_finding = all
        .iter()
        .find(|x| x.check == Check::PolicyReachesNobody && x.record.id == "p1");
    assert_eq!(p1_finding.map(|x| x.related.len()), Some(2));

    // Dismissals & counts
    let dism_target = &all[0];
    let did = dismissal_id(dism_target);
    let dismissals = vec![Dismissal {
        id: "dis-1".to_string(),
        recommendation_id: did,
        resource_type: dism_target.record.kind.as_str().to_string(),
        resource_id: dism_target.record.id.clone(),
        reason: "accepted".to_string(),
        dismissed_by_name: "Admin".to_string(),
        dismissed_at: Some("2026-11-14T03:00:00.000Z".to_string()),
    }];
    let (open, dismissed) = apply_dismissals(all.clone(), &dismissals);
    assert_eq!(dismissed.len(), 1);
    assert_eq!(open.len() + 1, all.len());
    let cnt = counts(&open);
    assert_eq!(
        cnt.needs_a_look,
        cnt.pages_will_not_arrive + cnt.worth_fixing
    );

    // Record IDs extraction
    let mon_ids = record_ids(&all, RecordKind::Monitor);
    assert!(mon_ids.contains(&"m1".to_string()));
    assert!(mon_ids.contains(&"m2".to_string()));

    // Redaction across Project, User, Domains (StatusPage/Dashboard/Form), related & details
    let mut ids: HashMap<RecordKind, HashSet<String>> = HashMap::new();
    ids.insert(
        RecordKind::StatusPage,
        ["sp-1".to_string()].into_iter().collect(),
    );
    ids.insert(
        RecordKind::Dashboard,
        ["dash-1".to_string()].into_iter().collect(),
    );
    ids.insert(
        RecordKind::Form,
        ["form-1".to_string()].into_iter().collect(),
    );
    ids.insert(
        RecordKind::ProjectSmtpConfig,
        ["smtp-1".to_string()].into_iter().collect(),
    );
    ids.insert(
        RecordKind::OnCallDutyPolicy,
        ["p1".to_string()].into_iter().collect(),
    );
    ids.insert(
        RecordKind::Monitor,
        ["m1".to_string()].into_iter().collect(),
    );
    let readable = Readable {
        ids,
        can_read_responders: false,
        detail_ids: HashSet::new(), // no permission for smtp-1 details!
    };
    assert!(!is_record_readable(
        &Record::new(RecordKind::StatusPageDomain, "spd-1", "status.acme.io"),
        &readable
    ));
    let redacted = redact_findings(&all, &readable);
    assert!(redacted
        .iter()
        .any(|x| x.record.kind == RecordKind::StatusPageDomain));
    assert!(redacted
        .iter()
        .any(|x| x.record.kind == RecordKind::DashboardDomain));
    assert!(redacted
        .iter()
        .any(|x| x.record.kind == RecordKind::FormDomain));
    assert!(!redacted.iter().any(|x| x.record.kind == RecordKind::User));
    // Details redacted on smtp-1 because detail_ids does not include smtp-1
    let smtp = redacted.iter().find(|x| x.record.id == "smtp-1");
    assert_eq!(smtp.and_then(|x| x.details.as_deref()), None);
    // Related trimmed to readable monitors only (m1 kept, m2 dropped)
    let p1_red = redacted
        .iter()
        .find(|x| x.check == Check::PolicyReachesNobody && x.record.id == "p1");
    assert_eq!(p1_red.map(|x| x.related.len()), Some(1));

    // findings_for_record across StatusPage, Dashboard, Form, and direct Monitor
    assert_eq!(
        findings_for_record(&all, RecordKind::StatusPage, "sp-1").len(),
        1
    );
    assert_eq!(
        findings_for_record(&all, RecordKind::Dashboard, "dash-1").len(),
        1
    );
    assert_eq!(
        findings_for_record(&all, RecordKind::Form, "form-1").len(),
        1
    );
    assert!(!findings_for_record(&all, RecordKind::Monitor, "m1").is_empty());
    assert!(findings_for_record(&all, RecordKind::User, "no-such").is_empty());
}
