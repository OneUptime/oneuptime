use super::product_analytics_and_rum::*;
use super::recording_rules::*;
use super::*;
use chrono::Utc;
use ou_config::EnvSource;
use serde_json::{Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

use chrono::TimeZone;

#[test]
fn recording_rule_expression_evaluates_precedence_parens_unary_and_guards() {
    let vars = HashMap::from([
        ("A".to_string(), 10.0),
        ("B".to_string(), 4.0),
        ("C".to_string(), 0.0),
    ]);
    assert_eq!(
        parse_and_eval_recording_expression("A + B * 2", &vars),
        Some(18.0)
    );
    assert_eq!(
        parse_and_eval_recording_expression("(A + B) * 2", &vars),
        Some(28.0)
    );
    assert_eq!(
        parse_and_eval_recording_expression("100 * (A - B) / A", &vars),
        Some(60.0)
    );
    assert_eq!(
        parse_and_eval_recording_expression("-B + A", &vars),
        Some(6.0)
    );
    assert_eq!(parse_and_eval_recording_expression("A / C", &vars), None);
    assert_eq!(parse_and_eval_recording_expression("A + Z", &vars), None);
    assert_eq!(parse_and_eval_recording_expression("A +", &vars), None);
    let deep = format!("{}A{}", "(".repeat(40), ")".repeat(40));
    assert_eq!(parse_and_eval_recording_expression(&deep, &vars), None);
}

#[test]
fn build_gauge_metric_row_full_sets_valid_retention_entity_and_string_attributes(
) -> Result<(), Box<dyn std::error::Error>> {
    let project_id = Uuid::nil();
    let entity_id = Uuid::parse_str("11111111-1111-1111-1111-111111111111")?;
    let ts = Utc
        .with_ymd_and_hms(2026, 5, 1, 12, 0, 0)
        .single()
        .ok_or("ts")?;
    let mut attrs = Map::new();
    attrs.insert("env".into(), Value::String("prod".into()));
    attrs.insert("status".into(), Value::Number(200.into()));

    let row = build_gauge_metric_row_full(
        project_id,
        "recorded.error_rate",
        0.05,
        ts,
        attrs,
        Some("%"),
        30,
        entity_id,
        "OpenTelemetry",
    );

    assert_eq!(row["name"], "recorded.error_rate");
    assert_eq!(row["unit"], "%");
    assert_eq!(row["primaryEntityId"], entity_id.to_string());
    assert_eq!(row["primaryEntityType"], "OpenTelemetry");
    assert_eq!(row["retentionDate"], "2026-05-31 12:00:00");
    assert_eq!(row["attributes"]["status"], "200");
    assert_eq!(row["attributes"]["env"], "prod");
    Ok(())
}

#[test]
fn product_analytics_retention_calendar_months_tiers_and_buckets(
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(normalize_pa_retention_months(None), 13);
    assert_eq!(normalize_pa_retention_months(Some(99)), 13);
    assert_eq!(normalize_pa_retention_months(Some(3)), 3);
    assert_eq!(normalize_pa_retention_months(Some(6)), 6);
    assert_eq!(normalize_pa_retention_months(Some(13)), 13);
    assert_eq!(normalize_pa_retention_months(Some(25)), 25);

    let mar31_2026 = Utc
        .with_ymd_and_hms(2026, 3, 31, 15, 30, 0)
        .single()
        .ok_or("mar31")?;
    let feb28_2026 = subtract_calendar_months(mar31_2026, 1);
    assert_eq!(
        feb28_2026.format("%Y-%m-%d %H:%M:%S").to_string(),
        "2026-02-28 15:30:00"
    );

    let mar31_2024 = Utc
        .with_ymd_and_hms(2024, 3, 31, 0, 0, 0)
        .single()
        .ok_or("mar31_2024")?;
    let feb29_2024 = subtract_calendar_months(mar31_2024, 1);
    assert_eq!(feb29_2024.format("%Y-%m-%d").to_string(), "2024-02-29");

    let may15 = Utc
        .with_ymd_and_hms(2026, 5, 15, 8, 0, 0)
        .single()
        .ok_or("may15")?;
    assert_eq!(
        subtract_calendar_months(may15, 13)
            .format("%Y-%m-%d")
            .to_string(),
        "2025-04-15"
    );

    let app_a = Uuid::parse_str("11111111-1111-1111-1111-111111111111")?;
    let app_b = Uuid::parse_str("22222222-2222-2222-2222-222222222222")?;
    let app_c = Uuid::parse_str("33333333-3333-3333-3333-333333333333")?;
    let buckets =
        build_pa_retention_buckets(&[(app_a, Some(3)), (app_b, Some(13)), (app_c, Some(25))]);
    let app_a_s = app_a.to_string();
    let app_b_s = app_b.to_string();
    let app_c_s = app_c.to_string();
    assert!(buckets.iter().any(|b| matches!(
        b,
        PaRetentionBucket::Only { months: 3, app_ids } if app_ids == &vec![app_a_s.clone()]
    )));
    assert!(buckets.iter().any(|b| matches!(
        b,
        PaRetentionBucket::AllBut { months: 13, excluded_app_ids }
            if excluded_app_ids.contains(&app_a_s) && excluded_app_ids.contains(&app_c_s) && !excluded_app_ids.contains(&app_b_s)
    )));
    assert!(!buckets.iter().any(|b| matches!(
        b,
        PaRetentionBucket::Only { months: 25, .. } | PaRetentionBucket::AllBut { months: 25, .. }
    )));
    Ok(())
}

#[test]
fn recording_rule_concurrency_defaults_to_8_and_enforces_min_1() {
    let default_env = EnvSource::from_pairs(std::iter::empty::<(&str, &str)>());
    assert_eq!(recording_rule_concurrency_from_env(&default_env), 8);

    let custom_env = EnvSource::from_pairs([("RECORDING_RULE_CONCURRENCY", "4")]);
    assert_eq!(recording_rule_concurrency_from_env(&custom_env), 4);

    let zero_env = EnvSource::from_pairs([("RECORDING_RULE_CONCURRENCY", "0")]);
    assert_eq!(recording_rule_concurrency_from_env(&zero_env), 8);

    let invalid_env = EnvSource::from_pairs([("RECORDING_RULE_CONCURRENCY", "fast")]);
    assert_eq!(recording_rule_concurrency_from_env(&invalid_env), 8);
}
