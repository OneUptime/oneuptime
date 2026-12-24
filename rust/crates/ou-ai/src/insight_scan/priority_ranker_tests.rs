//! Unit and live PostgreSQL/ClickHouse tests covering `insight_scan/priority_ranker.rs`.

use std::collections::HashMap;

use chrono::{Duration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn precise(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn to_sec(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// The figures told where the resources `ids` are set apart.
fn told_without(readings: &ImpactReadings, ids: &[u128]) -> EnrichedProjectImpactSignals {
    let set_apart = SetApart::of(ids.iter().map(|id| Uuid::from_u128(*id).to_string()));
    let mut signals = EnrichedProjectImpactSignals::default();
    signals.weigh(readings, &|id| !set_apart.has(id));
    signals
}

#[test]
fn the_figures_told_leave_out_the_resources_set_apart() {
    let slo = |id: u128, burn_rate: f64, remaining: f64, status: &str| SloReading {
        slo_id: Uuid::from_u128(id),
        service_id: "svc-shop".to_string(),
        burn_rate: Some(burn_rate),
        error_budget_remaining: Some(remaining),
        status: Some(status.to_string()),
    };
    let rum = |id: u128, frustrated: f64| RumReading {
        application_id: Uuid::from_u128(id).to_string(),
        service_names: vec!["shop".to_string(), "checkout".to_string()],
        signal: ImpactPriorityRumSignal {
            frustrated_session_rate_percent: Some(frustrated),
            ..ImpactPriorityRumSignal::default()
        },
    };
    let cost = |id: u128, daily: f64, percent: f64| CostReading {
        account_id: Uuid::from_u128(id).to_string(),
        service_name: "shop".to_string(),
        daily_increase_usd: Some(daily),
        increase_percent: Some(percent),
    };
    let readings = ImpactReadings {
        slos: vec![
            slo(1, 9.0, 0.0, "Budget Exhausted"),
            slo(2, 2.5, 40.0, "At Risk"),
            // Read twice: of the service itself, and through a monitor of it.
            slo(2, 2.5, 40.0, "At Risk"),
        ],
        rum: vec![rum(3, 50.0), rum(4, 12.0)],
        costs: vec![cost(5, 600.0, 20.0), cost(6, 40.0, 80.0)],
        ..ImpactReadings::default()
    };

    let whole = told_without(&readings, &[]);
    assert_eq!(
        whole.slo_by_service_id["svc-shop"],
        ImpactPrioritySloSignal {
            max_burn_rate: Some(9.0),
            min_error_budget_remaining_percent: Some(0.0),
            affected_slo_count: Some(2.0),
            is_budget_exhausted: Some(true),
            is_at_risk: Some(true),
        }
    );
    // The last application of the name, as before.
    let frustrated = |signals: &EnrichedProjectImpactSignals| {
        let rum = signals.rum_by_service_name.get("shop");
        rum.and_then(|rum| rum.frustrated_session_rate_percent)
    };
    assert_eq!(frustrated(&whole), Some(12.0));
    assert_eq!(
        whole.cost_by_service_name["shop"],
        ImpactPriorityCostSignal {
            daily_cost_increase_usd: Some(600.0),
            cost_increase_percent: Some(80.0),
            ..ImpactPriorityCostSignal::default()
        }
    );

    let told = told_without(&readings, &[1, 4, 5]);
    assert_eq!(
        told.slo_by_service_id["svc-shop"],
        ImpactPrioritySloSignal {
            max_burn_rate: Some(2.5),
            min_error_budget_remaining_percent: Some(40.0),
            affected_slo_count: Some(1.0),
            is_budget_exhausted: Some(false),
            is_at_risk: Some(true),
        }
    );
    assert_eq!(frustrated(&told), Some(50.0));
    assert_eq!(
        told.cost_by_service_name["shop"],
        ImpactPriorityCostSignal {
            daily_cost_increase_usd: Some(40.0),
            cost_increase_percent: Some(80.0),
            ..ImpactPriorityCostSignal::default()
        }
    );

    // A figure of nothing that is told is none, not a zero.
    let nothing = told_without(&readings, &[1, 2, 3, 4, 5, 6]);
    assert!(nothing.slo_by_service_id.is_empty());
    assert!(nothing.rum_by_service_name.is_empty());
    assert!(nothing.cost_by_service_name.is_empty());
}

/// A service called billing is of the first tier, and a cluster is called billing too.
#[test]
fn a_cluster_that_is_called_like_a_service_has_not_its_tier() {
    let service = Uuid::new_v4().to_string();
    let tier = "Tier 1 (Critical)".to_string();
    let enriched = EnrichedProjectImpactSignals {
        service_id_by_name: HashMap::from([("billing".to_string(), service.clone())]),
        service_tier_by_id: HashMap::from([(service, tier.clone())]),
        ..Default::default()
    };
    let tier_of = |insight_type: &'static str, resource_id: Option<Uuid>| {
        let candidate = InsightCandidate {
            insight_type,
            fingerprint: "fp".to_string(),
            title: "More errors than usual in billing".to_string(),
            detail_markdown: String::new(),
            severity: "High",
            evidence: json!({ "logSpike": { "topServices": [{ "serviceName": "billing" }] } }),
            service_name: Some("billing".to_string()),
            resource_id,
            telemetry_service_id: None,
            telemetry_exception_id: None,
            trace_id: None,
            metric_name: None,
        };
        build_signals_for_candidate(&candidate, &enriched).service_tier
    };
    let other = Some(Uuid::new_v4());
    assert_eq!(tier_of("ErrorLogSpike", None), Some(tier.clone()));
    assert_eq!(tier_of("ErrorLogSpike", other), None);
    // What a web application's visitors met goes by the application's name.
    assert_eq!(tier_of("RumFrustrationSpike", other), Some(tier));
}

#[test]
fn covers_extractors_occurrence_counts_and_direct_rum_signals() {
    let sid = Uuid::new_v4();
    assert_eq!(extract_service_id(Some(sid), None), sid.to_string());
    assert_eq!(
        extract_service_id(None, Some(&json!({"trace": {"serviceId": "SVC-1"}}))),
        "svc-1"
    );
    assert_eq!(
        extract_service_id(None, Some(&json!({"exception": {"serviceId": "SVC-2"}}))),
        "svc-2"
    );
    assert_eq!(extract_service_id(None, None), "");

    assert_eq!(extract_service_name(Some("  Billing "), None), "billing");
    assert_eq!(
        extract_service_name(
            None,
            Some(&json!({"logSpike": {"topServices": [{"serviceName": "Checkout"}]}}))
        ),
        "checkout"
    );
    assert_eq!(
        extract_service_name(
            None,
            Some(&json!({"llmBadAnswer": {"serviceName": "Payments"}}))
        ),
        "payments"
    );

    // candidate_occurrence_count across multiple evidence shapes.
    let mk_cand = |ev: Value| InsightCandidate {
        insight_type: "NewException",
        fingerprint: "fp".to_string(),
        title: "Err".to_string(),
        detail_markdown: String::new(),
        severity: "High",
        evidence: ev,
        service_name: Some("billing".to_string()),
        resource_id: None,
        telemetry_service_id: Some(sid),
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    };
    assert_eq!(
        candidate_occurrence_count(&mk_cand(
            json!({"exception": {"recentOccurrenceCount": 42}})
        )),
        42
    );
    assert_eq!(
        candidate_occurrence_count(&mk_cand(
            json!({"rumWebVitals": {"recentSampleCount": "15"}})
        )),
        15
    );
    assert_eq!(candidate_occurrence_count(&mk_cand(json!({}))), 0);

    // extract_direct_rum_signal across rumFrustration & productFunnel shapes.
    assert!(extract_direct_rum_signal(None).is_none());
    let rum1 = extract_direct_rum_signal(Some(&json!({
        "rumFrustration": { "recentSessionCount": 100, "recentFrustratedSessionCount": 25 }
    })));
    assert_eq!(
        rum1.as_ref()
            .and_then(|r| r.frustrated_session_rate_percent),
        Some(25.0)
    );
    let rum2 = extract_direct_rum_signal(Some(&json!({
        "productFunnel": { "percentagePointDrop": 18.0 }
    })));
    assert_eq!(
        rum2.as_ref().and_then(|r| r.conversion_drop_percent),
        Some(18.0)
    );
    assert!(extract_direct_rum_signal(Some(&json!({}))).is_none());

    // dedupe_bounded & json_to_finite_f64 edge cases.
    assert_eq!(
        dedupe_bounded(
            &[
                "a".to_string(),
                "a".to_string(),
                "b".to_string(),
                "c".to_string()
            ],
            2
        ),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(json_to_finite_f64(&json!("12.5")), Some(12.5));
    assert_eq!(json_to_finite_f64(&json!("not-num")), None);
}

#[tokio::test]
async fn covers_rank_candidates_for_scan_and_rank_insights_for_routing_live() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, clickhouse)) = ou_db_ch::testing::fresh_clickhouse_tables(&[
        "ExceptionItemV3",
        "RumSessionV1",
        "SpanItemV3",
    ])
    .await?
    else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let tier1_svc = Uuid::new_v4();
    let tier4_svc = Uuid::new_v4();
    let exc_id = Uuid::new_v4();
    let slo_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceTier")
           VALUES ($1, 1, $3, 'checkout', $4, 'Tier 1 (Critical)'),
                  ($2, 1, $3, 'internal-docs', $5, 'Tier 4 (Low)')"#,
    )
    .bind(tier1_svc)
    .bind(tier4_svc)
    .bind(project_id)
    .bind(format!("chk-{tier1_svc}"))
    .bind(format!("docs-{tier4_svc}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "fingerprint")
           VALUES ($1, 1, $2, $3, 'TypeError', 'card null', 'fp-rank-1')"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(tier1_svc)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "targetPercentage", "windowDays", "windowType", "sliType",
               "sloStatus", "atRiskThresholdPercentage", "multiMonitorMode", "isEnabled",
               "isArchived", "deploymentsAllowed", "errorBudgetRemainingPercentage", "currentBurnRate")
           VALUES ($1, 1, $2, 'Checkout SLO', $3, 99.9, 30, 'Rolling', 'ServiceErrorRate',
               'Breached', 20.0, 'AllMonitors', TRUE, FALSE, FALSE, 0.0, 8.5)"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .bind(format!("slo-{slo_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(tier1_svc)
    .execute(&pool)
    .await?;

    // Monitor-linked At Risk SLO + CloudAccount FinOps cost anomaly for `checkout`!
    let mon_status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let mon_slo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isArchived")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1, FALSE)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "disableActiveMonitoring",
               "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
               "isArchived", "isOwnerNotifiedOfResourceCreation",
               "keepMonitoringDuringIncidents", "keepResponseContent"
           )
           VALUES ($1, 1, $2, 'Checkout Mon', $3, 'API', $4, FALSE, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ($1, $2)"#)
        .bind(monitor_id)
        .bind(tier1_svc)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "targetPercentage", "windowDays", "windowType", "sliType",
               "sloStatus", "atRiskThresholdPercentage", "multiMonitorMode", "isEnabled",
               "isArchived", "deploymentsAllowed", "errorBudgetRemainingPercentage", "currentBurnRate")
           VALUES ($1, 1, $2, 'Monitor SLO', $3, 99.5, 30, 'Rolling', 'MonitorAvailability',
               'At Risk', 20.0, 'AllMonitors', TRUE, FALSE, TRUE, 15.0, 2.5)"#,
    )
    .bind(mon_slo_id)
    .bind(project_id)
    .bind(format!("mslo-{mon_slo_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(mon_slo_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudAccount" (
               "_id", "version", "projectId", "name", "provider", "accountId",
               "environment", "aiRemediationMode", "isAiInvestigationEnabled",
               "isAiLogReadEnabled", "costSummary"
           )
           VALUES ($1, 1, $2, 'AWS Prod', 'AWS', '123456789012', 'Production', 'Suggest', TRUE, TRUE, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "currency": "USD",
        "anomalies": [
            {
                "service": "checkout",
                "day": (now - Duration::days(1)).format("%Y-%m-%d").to_string(),
                "amount": 350.0,
                "usual": 100.0
            }
        ]
    }))
    .execute(&pool)
    .await?;

    // Seed ClickHouse exceptions with distinct user IDs so affected_users_by_exception is populated!
    let exc_rows: String = (0..15)
        .map(|i| {
            let t = now - Duration::minutes(10 + i);
            format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": project_id.to_string(),
                    "primaryEntityId": tier1_svc.to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "time": precise(t),
                    "timeUnixNano": t.timestamp_nanos_opt().unwrap_or_default(),
                    "exceptionType": "TypeError",
                    "fingerprint": "fp-rank-1",
                    "attributes": { "enduser.id": format!("user-{i}") },
                    "duplicateOf": "",
                    "retentionDate": to_sec(now + Duration::days(30)),
                    "createdAt": to_sec(now),
                })
            )
        })
        .collect();
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3Local", exc_rows.as_bytes())
        .await?;

    // 1. rank_candidates_for_scan: Tier-1 + breached SLO + affected users ranks BEFORE Tier-4!
    let nothing_apart = SetApart::default();
    assert!(rank_candidates_for_scan(
        &pool,
        Some(&clickhouse),
        project_id,
        &[],
        now,
        &nothing_apart
    )
    .await
    .is_empty());

    let candidates = vec![
        InsightCandidate {
            insight_type: "LogNoisyPattern",
            fingerprint: "fp-low".to_string(),
            title: "Noisy debug log".to_string(),
            detail_markdown: String::new(),
            severity: "Medium",
            evidence: json!({"occurrenceCount": 5}),
            service_name: Some("internal-docs".to_string()),
            resource_id: None,
            telemetry_service_id: Some(tier4_svc),
            telemetry_exception_id: None,
            trace_id: None,
            metric_name: None,
        },
        InsightCandidate {
            insight_type: "NewException",
            fingerprint: "fp-high".to_string(),
            title: "Checkout TypeError".to_string(),
            detail_markdown: String::new(),
            severity: "Medium",
            evidence: json!({
                "occurrenceCount": 50,
                "costDelta": { "dailyCostIncreaseUsd": 120.0, "costIncreasePercent": 40.0 }
            }),
            service_name: Some("checkout".to_string()),
            resource_id: None,
            telemetry_service_id: Some(tier1_svc),
            telemetry_exception_id: Some(exc_id),
            trace_id: None,
            metric_name: None,
        },
    ];
    let ranked = rank_candidates_for_scan(
        &pool,
        Some(&clickhouse),
        project_id,
        &candidates,
        now,
        &nothing_apart,
    )
    .await;
    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0].fingerprint, "fp-high");
    assert!(ranked[0].evidence.get("impactPriority").is_some());

    // 2. rank_insights_for_routing with preloaded services AND without preloaded services!
    assert!(
        rank_insights_for_routing(&pool, Some(&clickhouse), project_id, Vec::new(), now, None)
            .await
            .is_empty()
    );

    let insights = vec![
        RankableInsight {
            id: Uuid::new_v4(),
            fingerprint: "i-low".to_string(),
            title: "Low".to_string(),
            severity: "Low".to_string(),
            occurrence_count: 1,
            detected_at: now,
            service_name: Some("internal-docs".to_string()),
            telemetry_service_id: Some(tier4_svc),
            telemetry_exception_id: None,
            evidence: None,
        },
        RankableInsight {
            id: Uuid::new_v4(),
            fingerprint: "i-high".to_string(),
            title: "High".to_string(),
            severity: "High".to_string(),
            occurrence_count: 20,
            detected_at: now,
            service_name: Some("checkout".to_string()),
            telemetry_service_id: Some(tier1_svc),
            telemetry_exception_id: Some(exc_id),
            evidence: Some(ranked[0].evidence.clone()),
        },
    ];
    let mut preloaded = HashMap::new();
    preloaded.insert(
        tier1_svc.to_string(),
        PreloadedServiceMetadata {
            id: tier1_svc,
            name: Some("checkout".to_string()),
            service_tier: Some("Tier 1 (Critical)".to_string()),
        },
    );
    let routed = rank_insights_for_routing(
        &pool,
        Some(&clickhouse),
        project_id,
        insights.clone(),
        now,
        Some(&preloaded),
    )
    .await;
    assert_eq!(routed[0].fingerprint, "i-high");

    // Service Map blast radius (InventoryItem + InventoryItemRelationship -> L576-581)
    // and non-USD CloudAccount FinOps inUsd.anomalies (L1455-1458)!
    sqlx::query(
        r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityKey", "entityType", "resourceType", "resourceId")
           VALUES ($1, 1, $3, 'svc:checkout', 'Service', 'Service', $4),
                  ($2, 1, $3, 'svc:docs', 'Service', 'Service', $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(tier1_svc)
    .bind(tier4_svc)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "InventoryItemRelationship" ("_id", "version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType")
           VALUES ($1, 1, $2, 'svc:docs', 'svc:checkout', 'DependsOn')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "environment", "costSummary")
           VALUES ($1, 1, $2, 'EU AWS', 'AWS', '999999999999', 'Production', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "currency": "EUR",
        "inUsd": {
            "anomalies": [{
                "service": "checkout",
                "day": now.format("%Y-%m-%d").to_string(),
                "delta": 450.0,
                "percentDelta": 85.0
            }]
        }
    }))
    .execute(&pool)
    .await?;

    // Name-only, ID-only, and empty candidates exercise service_id_by_name, service_name_by_id,
    // blast_radius (L576-581), inUsd.anomalies (L1455-1458), and empty-request early return (L644-646)!
    let extra_candidates = vec![
        RankableInsight {
            id: Uuid::new_v4(),
            fingerprint: "i-name-only".to_string(),
            title: "Name only".to_string(),
            severity: "Warning".to_string(),
            occurrence_count: 5,
            detected_at: now,
            service_name: Some("checkout".to_string()),
            telemetry_service_id: None,
            telemetry_exception_id: None,
            evidence: None,
        },
        RankableInsight {
            id: Uuid::new_v4(),
            fingerprint: "i-id-only".to_string(),
            title: "ID only".to_string(),
            severity: "Warning".to_string(),
            occurrence_count: 5,
            detected_at: now,
            service_name: None,
            telemetry_service_id: Some(tier1_svc),
            telemetry_exception_id: None,
            evidence: None,
        },
    ];
    let routed_extra = rank_insights_for_routing(
        &pool,
        Some(&clickhouse),
        project_id,
        extra_candidates,
        now,
        None,
    )
    .await;
    assert_eq!(routed_extra.len(), 2);

    let no_svc_only = vec![RankableInsight {
        id: Uuid::new_v4(),
        fingerprint: "i-blank".to_string(),
        title: "Blank".to_string(),
        severity: "Low".to_string(),
        occurrence_count: 1,
        detected_at: now,
        service_name: None,
        telemetry_service_id: None,
        telemetry_exception_id: None,
        evidence: None,
    }];
    assert_eq!(
        rank_insights_for_routing(&pool, Some(&clickhouse), project_id, no_svc_only, now, None)
            .await
            .len(),
        1
    );

    // OPEN PG pool + unreachable ClickHouse exercises CH-specific error branches
    // (read_affected_users_by_exception L1169-1174 and read_rum_signals L1332-1337)!
    let bad_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))
        .map_err(|e| format!("bad ch: {e}"))?;
    let ch_degraded = rank_insights_for_routing(
        &pool,
        Some(&bad_ch),
        project_id,
        insights.clone(),
        now,
        None,
    )
    .await;
    assert!(!ch_degraded.is_empty());

    // Closed PG pool + unreachable ClickHouse exercises all PG fail-open error recovery branches!
    pool.close().await;
    let degraded =
        rank_insights_for_routing(&pool, Some(&bad_ch), project_id, insights, now, None).await;
    assert!(!degraded.is_empty());

    Ok(())
}

/// Of 302 services the two asked for are read, one by its name and one by its id.
#[tokio::test]
async fn the_services_of_an_insight_are_read_by_name_and_id_however_many_there_are() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, checkout, payments) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceTier")
           SELECT gen_random_uuid(), 1, $1, 'service-' || n, 'service-' || n, 'Tier 3 (Standard)'
           FROM generate_series(1, 300) n"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceTier")
           VALUES ($1, 1, $3, 'Checkout', 'checkout', 'Tier 1 (Critical)'),
                  ($2, 1, $3, 'payments', 'payments', 'Tier 4 (Low)')"#,
    )
    .bind(checkout)
    .bind(payments)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let mut signals = EnrichedProjectImpactSignals::default();
    read_service_metadata(
        &pool,
        project_id,
        &[payments.to_string()],
        &["checkout".to_string(), "unknown".to_string()],
        None,
        &mut signals,
    )
    .await;
    let mut found: Vec<(String, String)> = signals.service_id_by_name.into_iter().collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("checkout".to_string(), checkout.to_string()),
            ("payments".to_string(), payments.to_string()),
        ]
    );
    let tiers = &signals.service_tier_by_id;
    assert_eq!(tiers.len(), 2);
    assert_ne!(
        tiers.get(&checkout.to_string()),
        tiers.get(&payments.to_string())
    );
    Ok(())
}
