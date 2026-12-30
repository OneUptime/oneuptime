//! Exhaustive unit tests covering `insight_scan/impact_priority.rs`.

use chrono::Utc;
use serde_json::json;

use super::*;

#[test]
fn covers_normalizers_scoring_curves_and_edge_cases() {
    // normalize_severity: all 5 levels + empty/unknown.
    assert_eq!(normalize_severity(None), None);
    assert_eq!(normalize_severity(Some("  ")), None);
    assert_eq!(normalize_severity(Some("unknown")), None);
    for (raw, expected) in [
        ("sev0", ImpactPrioritySeverity::Critical),
        ("p1", ImpactPrioritySeverity::Critical),
        ("blocker", ImpactPrioritySeverity::Critical),
        ("sev-2", ImpactPrioritySeverity::High),
        ("urgent", ImpactPrioritySeverity::High),
        ("moderate", ImpactPrioritySeverity::Medium),
        ("warn", ImpactPrioritySeverity::Medium),
        ("sev 4", ImpactPrioritySeverity::Low),
        ("trivial", ImpactPrioritySeverity::Low),
        ("informational", ImpactPrioritySeverity::Info),
        ("p5", ImpactPrioritySeverity::Info),
    ] {
        assert_eq!(normalize_severity(Some(raw)), Some(expected), "{raw}");
    }

    // normalize_service_tier: enum names, shorthands, unknown.
    assert_eq!(normalize_service_tier(None), None);
    assert_eq!(normalize_service_tier(Some("  ")), None);
    assert_eq!(normalize_service_tier(Some("tier9")), None);
    for (raw, expected) in [
        ("Tier 1 (Critical)", ServiceTier::Tier1),
        ("t1", ServiceTier::Tier1),
        ("tier-2", ServiceTier::Tier2),
        ("Tier 3 (Standard)", ServiceTier::Tier3),
        ("standard", ServiceTier::Tier3),
        ("t4", ServiceTier::Tier4),
    ] {
        assert_eq!(normalize_service_tier(Some(raw)), Some(expected), "{raw}");
    }

    // score_affected_users: 0, log curve, share boost.
    assert_eq!(score_affected_users(0.0, None), 0.0);
    assert!(score_affected_users(50.0, None) > 0.0);
    assert_eq!(score_affected_users(10.0, Some(20.0)), 100.0);

    // score_slo_burn: none, exhausted, at_risk, count-only, multi-SLO bonus, healthy 0.
    assert_eq!(score_slo_burn(&ImpactPrioritySloSignal::default()), None);
    assert_eq!(
        score_slo_burn(&ImpactPrioritySloSignal {
            is_budget_exhausted: Some(true),
            affected_slo_count: Some(3.0),
            ..Default::default()
        }),
        Some(100.0)
    );
    assert_eq!(
        score_slo_burn(&ImpactPrioritySloSignal {
            is_at_risk: Some(true),
            ..Default::default()
        }),
        Some(65.0)
    );
    assert_eq!(
        score_slo_burn(&ImpactPrioritySloSignal {
            affected_slo_count: Some(2.0),
            ..Default::default()
        }),
        Some(60.0)
    );
    assert_eq!(
        score_slo_burn(&ImpactPrioritySloSignal {
            max_burn_rate: Some(0.0),
            min_error_budget_remaining_percent: Some(100.0),
            ..Default::default()
        }),
        Some(0.0)
    );

    // score_blast_radius: none, zero, connected vs dependent.
    assert_eq!(
        score_blast_radius(&ImpactPriorityBlastRadiusSignal::default()),
        None
    );
    assert_eq!(
        score_blast_radius(&ImpactPriorityBlastRadiusSignal {
            connected_service_count: Some(0.0),
            dependent_service_count: Some(0.0),
        }),
        Some(0.0)
    );
    assert!(
        score_blast_radius(&ImpactPriorityBlastRadiusSignal {
            connected_service_count: Some(4.0),
            dependent_service_count: Some(3.0),
        })
        .unwrap_or(0.0)
            > 40.0
    );

    // score_rum_impact & score_cost_delta: all branches.
    assert_eq!(score_rum_impact(&ImpactPriorityRumSignal::default()), None);
    assert!(
        score_rum_impact(&ImpactPriorityRumSignal {
            conversion_drop_percent: Some(15.0),
            frustrated_session_rate_percent: Some(20.0),
            error_session_rate_percent: Some(10.0),
            frustration_count: Some(50.0),
        })
        .unwrap_or(0.0)
            > 50.0
    );
    assert!(
        score_rum_impact(&ImpactPriorityRumSignal {
            frustration_count: Some(25.0),
            ..Default::default()
        })
        .unwrap_or(0.0)
            > 0.0
    );
    assert_eq!(score_cost_delta(&ImpactPriorityCostSignal::default()), None);
    assert!(
        score_cost_delta(&ImpactPriorityCostSignal {
            monthly_cost_increase_usd: Some(3000.0),
            ..Default::default()
        })
        .unwrap_or(0.0)
            > 40.0
    );
    assert!(
        score_cost_delta(&ImpactPriorityCostSignal {
            cost_increase_percent: Some(100.0),
            ..Default::default()
        })
        .unwrap_or(0.0)
            > 30.0
    );

    // Helpers: group_integer_digits, format_compact_number, join_with_and, infer_severity_from_score, band_for_score.
    assert_eq!(format_int(1_234_567.0), "1,234,567");
    assert_eq!(format_compact_number(1_234.5), "1,234.5");
    assert_eq!(join_with_and(&[]), "");
    assert_eq!(join_with_and(&["a".to_string()]), "a");
    assert_eq!(
        join_with_and(&["a".to_string(), "b".to_string()]),
        "a and b"
    );
    assert_eq!(
        join_with_and(&["a".to_string(), "b".to_string(), "c".to_string()]),
        "a, b, and c"
    );
    assert_eq!(
        infer_severity_from_score(95.0),
        ImpactPrioritySeverity::Critical
    );
    assert_eq!(
        infer_severity_from_score(75.0),
        ImpactPrioritySeverity::High
    );
    assert_eq!(
        infer_severity_from_score(50.0),
        ImpactPrioritySeverity::Medium
    );
    assert_eq!(infer_severity_from_score(20.0), ImpactPrioritySeverity::Low);
    assert_eq!(infer_severity_from_score(5.0), ImpactPrioritySeverity::Info);
    assert_eq!(band_for_score(85.0), ImpactPriorityBand::Critical);
    assert_eq!(band_for_score(65.0), ImpactPriorityBand::High);
    assert_eq!(band_for_score(40.0), ImpactPriorityBand::Medium);
    assert_eq!(band_for_score(10.0), ImpactPriorityBand::Low);
}

#[test]
fn covers_full_scoring_explanations_evidence_roundtrip_and_ranking_tiebreakers() {
    // 1. Empty signals -> 0/100 Low with "no impact signals" sentence.
    let empty_res = score_impact_priority(
        &ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Insight,
            id: Some("i-empty".to_string()),
            fingerprint: None,
            title: None,
            occurrence_count: None,
            detected_at_ms: 1000,
            signals: ImpactPrioritySignals::default(),
        },
        None,
    );
    assert_eq!(empty_res.score, 0.0);
    assert!(empty_res.explanation.contains("no impact signals"));

    // 2. All-zero signals -> available_factor_count > 0, minimal active impact branch!
    let zero_res = score_impact_priority(
        &ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Insight,
            id: Some("i-zero".to_string()),
            fingerprint: None,
            title: None,
            occurrence_count: None,
            detected_at_ms: 1000,
            signals: ImpactPrioritySignals {
                affected_users: Some(0.0),
                slo: Some(ImpactPrioritySloSignal {
                    max_burn_rate: Some(0.0),
                    ..Default::default()
                }),
                blast_radius: Some(ImpactPriorityBlastRadiusSignal {
                    connected_service_count: Some(0.0),
                    dependent_service_count: Some(0.0),
                }),
                rum: Some(ImpactPriorityRumSignal {
                    frustration_count: Some(0.0),
                    ..Default::default()
                }),
                cost_delta: Some(ImpactPriorityCostSignal {
                    daily_cost_increase_usd: Some(0.0),
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
        None,
    );
    assert!(zero_res.explanation.contains("minimal active impact"));

    // 3. Full rich signals with custom weights + evidence serialization/deserialization + extract + attach!
    let rich_signals = ImpactPrioritySignals {
        affected_users: Some(500.0),
        total_active_users: Some(2_000.0),
        slo: Some(ImpactPrioritySloSignal {
            max_burn_rate: Some(6.5),
            min_error_budget_remaining_percent: Some(12.0),
            affected_slo_count: Some(2.0),
            is_at_risk: Some(true),
            is_budget_exhausted: Some(false),
        }),
        service_tier: Some("Tier 1 (Critical)".to_string()),
        blast_radius: Some(ImpactPriorityBlastRadiusSignal {
            connected_service_count: Some(8.0),
            dependent_service_count: Some(4.0),
        }),
        rum: Some(ImpactPriorityRumSignal {
            conversion_drop_percent: Some(12.0),
            frustrated_session_rate_percent: Some(18.0),
            error_session_rate_percent: Some(5.0),
            frustration_count: Some(100.0),
        }),
        cost_delta: Some(ImpactPriorityCostSignal {
            daily_cost_increase_usd: Some(250.0),
            monthly_cost_increase_usd: None,
            cost_increase_percent: Some(45.0),
        }),
        severity: Some("Critical".to_string()),
        severity_score: None,
    };
    let custom_weights = ImpactPriorityWeights {
        affected_users: 30.0,
        slo_burn: 25.0,
        service_tier: 15.0,
        blast_radius: 10.0,
        rum_impact: 10.0,
        cost_delta: 5.0,
        severity: 5.0,
    };
    let rich = score_impact_priority(
        &ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Insight,
            id: Some("i-rich".to_string()),
            fingerprint: Some("fp-rich".to_string()),
            title: Some("Checkout outage".to_string()),
            occurrence_count: Some(42.0),
            detected_at_ms: 2_000,
            signals: rich_signals.clone(),
        },
        Some(custom_weights),
    );
    assert_eq!(rich.band, ImpactPriorityBand::Critical);
    assert!(rich.explanation_sentences.len() >= 6);

    let ev_struct = to_impact_priority_evidence(&rich, &rich_signals, Utc::now());
    let mut ev_json = json!({"other": 1});
    attach_impact_priority_evidence(&mut ev_json, &ev_struct);
    let parsed_ev = from_evidence(Some(&ev_json));
    assert!(parsed_ev.is_some());
    // attach onto non-object replaces with object.
    let mut non_obj = json!("scalar");
    attach_impact_priority_evidence(&mut non_obj, &ev_struct);
    assert!(non_obj.get("impactPriority").is_some());

    let extracted = extract_signals_from_insight(Some("High"), Some(&ev_json));
    assert_eq!(extracted.affected_users, Some(500.0));
    assert!(extracted.slo.is_some());
    assert!(extracted.blast_radius.is_some());
    assert!(extracted.rum.is_some());
    assert!(extracted.cost_delta.is_some());

    // score_persisted_insight when only persisted score exists vs rich evidence.
    let mut persisted_ev =
        to_impact_priority_evidence(&rich, &ImpactPrioritySignals::default(), Utc::now());
    persisted_ev.score = 82.0;
    persisted_ev.available_factor_count = 2;
    let mut persisted_only = json!({});
    attach_impact_priority_evidence(&mut persisted_only, &persisted_ev);
    let scored_p = score_persisted_insight(
        Some("p1"),
        Some("fp1"),
        Some("Persisted"),
        Some("Low"),
        Some(5.0),
        3_000,
        Some(&persisted_only),
    );
    assert!(scored_p.score >= 80.0);

    // Sub-branches of evaluate_slo_burn, evaluate_blast_radius, evaluate_rum_impact, evaluate_cost_delta:
    for sig in [
        ImpactPrioritySignals {
            slo: Some(ImpactPrioritySloSignal {
                is_budget_exhausted: Some(true),
                max_burn_rate: Some(10.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            slo: Some(ImpactPrioritySloSignal {
                is_budget_exhausted: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            slo: Some(ImpactPrioritySloSignal {
                max_burn_rate: Some(4.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            slo: Some(ImpactPrioritySloSignal {
                min_error_budget_remaining_percent: Some(25.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            slo: Some(ImpactPrioritySloSignal {
                affected_slo_count: Some(2.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            blast_radius: Some(ImpactPriorityBlastRadiusSignal {
                connected_service_count: None,
                dependent_service_count: Some(3.0),
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            blast_radius: Some(ImpactPriorityBlastRadiusSignal {
                connected_service_count: Some(5.0),
                dependent_service_count: None,
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            rum: Some(ImpactPriorityRumSignal {
                frustration_count: Some(12.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            cost_delta: Some(ImpactPriorityCostSignal {
                daily_cost_increase_usd: Some(50.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            cost_delta: Some(ImpactPriorityCostSignal {
                cost_increase_percent: Some(30.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        ImpactPrioritySignals {
            severity_score: Some(72.0),
            ..Default::default()
        },
    ] {
        let r = score_impact_priority(
            &ImpactPriorityInput {
                entity_kind: ImpactPriorityEntityKind::Exception,
                id: None,
                fingerprint: None,
                title: None,
                occurrence_count: None,
                detected_at_ms: 100,
                signals: sig,
            },
            None,
        );
        assert!(r.available_factor_count >= 1);
    }

    // compare_impact_priority tie-breakers across Incident/Alert/Exception/Insight, occurrence_count, detected_at_ms, stable_key.
    let r_b = score_impact_priority(
        &ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Insight,
            id: Some("b".to_string()),
            fingerprint: None,
            title: None,
            occurrence_count: Some(5.0),
            detected_at_ms: 1000,
            signals: ImpactPrioritySignals {
                severity: Some("Medium".to_string()),
                ..Default::default()
            },
        },
        None,
    );
    let r_a = score_impact_priority(
        &ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Incident,
            id: Some("a".to_string()),
            fingerprint: None,
            title: None,
            occurrence_count: Some(10.0),
            detected_at_ms: 2000,
            signals: ImpactPrioritySignals {
                severity: Some("Medium".to_string()),
                ..Default::default()
            },
        },
        None,
    );
    assert_eq!(compare_impact_priority(&r_a, &r_b), Ordering::Less);
    assert_eq!(compare_impact_priority(&r_b, &r_a), Ordering::Greater);
}

#[test]
fn covers_factor_metadata_unscored_branches_and_rich_evaluation_sentences() {
    for key in ImpactPriorityFactorKey::ALL {
        assert!(!key.as_str().is_empty());
        assert!(!key.label().is_empty());
        assert!(key.default_weight() > 0.0);
    }

    // Empty / unscored signals (Some(default) -> available=false branches)
    let empty_eval = score_impact_priority(
        &ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Alert,
            id: Some("empty".to_string()),
            fingerprint: Some("fp-empty".to_string()),
            title: Some("Empty signals".to_string()),
            occurrence_count: Some(0.0),
            detected_at_ms: 500,
            signals: ImpactPrioritySignals {
                slo: Some(ImpactPrioritySloSignal::default()),
                rum: Some(ImpactPriorityRumSignal::default()),
                cost_delta: Some(ImpactPriorityCostSignal::default()),
                blast_radius: Some(ImpactPriorityBlastRadiusSignal::default()),
                service_tier: Some("invalid-tier".to_string()),
                severity: Some("not-a-severity".to_string()),
                severity_score: None,
                affected_users: None,
                total_active_users: None,
            },
        },
        None,
    );
    assert_eq!(empty_eval.available_factor_count, 0);

    // Rich signals exercising every sentence/summary formatter in evaluate_slo_burn,
    // evaluate_rum_impact, and evaluate_cost_delta (monthly fallback & percent increase).
    let rich = score_impact_priority(
        &ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Exception,
            id: Some("rich".to_string()),
            fingerprint: None,
            title: Some("Rich signals".to_string()),
            occurrence_count: Some(42.0),
            detected_at_ms: 900,
            signals: ImpactPrioritySignals {
                affected_users: Some(500.0),
                total_active_users: Some(1_000.0),
                slo: Some(ImpactPrioritySloSignal {
                    max_burn_rate: Some(12.5),
                    min_error_budget_remaining_percent: Some(4.0),
                    affected_slo_count: Some(2.0),
                    is_budget_exhausted: Some(true),
                    is_at_risk: Some(true),
                }),
                rum: Some(ImpactPriorityRumSignal {
                    conversion_drop_percent: Some(18.5),
                    frustrated_session_rate_percent: Some(25.0),
                    error_session_rate_percent: Some(15.0),
                    frustration_count: Some(120.0),
                }),
                cost_delta: Some(ImpactPriorityCostSignal {
                    daily_cost_increase_usd: None,
                    monthly_cost_increase_usd: Some(6_000.0),
                    cost_increase_percent: Some(35.0),
                }),
                blast_radius: Some(ImpactPriorityBlastRadiusSignal {
                    connected_service_count: Some(5.0),
                    dependent_service_count: Some(3.0),
                }),
                service_tier: Some("tier1".to_string()),
                severity: Some("Critical".to_string()),
                severity_score: None,
            },
        },
        None,
    );
    assert!(rich.available_factor_count >= 6);
    assert!(rich.score > 50.0);

    // SLO at-risk without exhausted + cost daily directly + negative cost (unscored or zero).
    let mid = score_impact_priority(
        &ImpactPriorityInput {
            entity_kind: ImpactPriorityEntityKind::Insight,
            id: None,
            fingerprint: Some("fp-mid".to_string()),
            title: None,
            occurrence_count: Some(3.0),
            detected_at_ms: 700,
            signals: ImpactPrioritySignals {
                slo: Some(ImpactPrioritySloSignal {
                    max_burn_rate: Some(2.5),
                    min_error_budget_remaining_percent: Some(18.0),
                    affected_slo_count: Some(1.0),
                    is_budget_exhausted: Some(false),
                    is_at_risk: Some(true),
                }),
                rum: Some(ImpactPriorityRumSignal {
                    conversion_drop_percent: None,
                    frustrated_session_rate_percent: None,
                    error_session_rate_percent: Some(8.0),
                    frustration_count: Some(20.0),
                }),
                cost_delta: Some(ImpactPriorityCostSignal {
                    daily_cost_increase_usd: Some(250.0),
                    monthly_cost_increase_usd: None,
                    cost_increase_percent: Some(12.0),
                }),
                ..Default::default()
            },
        },
        None,
    );
    assert!(mid.available_factor_count >= 3);
}
