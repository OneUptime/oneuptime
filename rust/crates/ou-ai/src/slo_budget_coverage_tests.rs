use std::cmp::Ordering;

use chrono::Utc;
use uuid::Uuid;

use super::{
    compare_slo_severity, compute_policy_tier, locale_compare, read_burn_rate_rules,
    tier_exit_percentage, EvaluatedSloSummary, SloPolicyTierInput,
};

fn tier(id: &str, threshold: f64) -> SloPolicyTierInput {
    SloPolicyTierInput {
        id: Some(id.to_string()),
        service_level_objective_id: None,
        name: Some(format!("Tier {id}")),
        threshold_percentage: Some(threshold),
        what_we_do: None,
        freezes_deployments: Some(threshold <= 0.0),
        is_enabled: Some(true),
    }
}

#[test]
fn tier_hysteresis_locale_compare_and_severity_ordering() {
    assert_eq!(tier_exit_percentage(0.0), 2.0);
    assert_eq!(tier_exit_percentage(-5.0), 2.0);
    assert_eq!(tier_exit_percentage(20.0), 25.0);

    let t_zero = tier("t-zero", 0.0);
    let t_warn_b = tier("t-b", 20.0);
    let t_warn_a = tier("t-a", 20.0);
    let tiers = [&t_warn_b, &t_zero, &t_warn_a];

    // NaN budget keeps current tier
    let kept = compute_policy_tier(f64::NAN, &tiers, Some("t-a"));
    assert_eq!(kept.and_then(|t| t.id.as_deref()), Some("t-a"));

    // Worse tier entered immediately (target_at <= current_at)
    let worse = compute_policy_tier(0.0, &tiers, Some("t-a"));
    assert_eq!(worse.and_then(|t| t.id.as_deref()), Some("t-zero"));

    // Hysteresis holds current tier until clearing exit percentage (20 + 5 = 25)
    let held = compute_policy_tier(22.0, &tiers, Some("t-a"));
    assert_eq!(held.and_then(|t| t.id.as_deref()), Some("t-a"));

    // Clearing exit percentage exits tier
    let cleared = compute_policy_tier(26.0, &tiers, Some("t-a"));
    assert!(cleared.is_none());

    // locale_compare: case-insensitive first, then lowercase before uppercase
    assert_eq!(locale_compare("alpha", "Beta"), Ordering::Less);
    assert_eq!(locale_compare("alpha", "Alpha"), Ordering::Less);
    assert_eq!(locale_compare("Alpha", "Alpha"), Ordering::Equal);

    let s1 = EvaluatedSloSummary {
        slo_id: "1".to_string(),
        slo_name: "api".to_string(),
        service_ids: Vec::new(),
        deployments_allowed: true,
        is_frozen: false,
        is_burn_rate_elevated: false,
        is_burn_rate_critical: false,
        has_firing_burn_rate_rule: false,
        policy_tier_id: None,
        policy_tier_name: None,
        policy_tier_threshold_percentage: None,
        policy_tier_what_we_do: None,
        error_budget_remaining_percentage: Some(50.0),
        current_burn_rate: Some(1.0),
        slo_status: None,
        frozen_at: None,
    };
    let s2 = EvaluatedSloSummary {
        slo_name: "Api".to_string(),
        ..s1.clone()
    };
    assert_eq!(compare_slo_severity(&s1, &s2), Ordering::Less);
}

#[tokio::test]
async fn read_burn_rate_rules_loads_enabled_rows_from_pg() -> Result<(), Box<dyn std::error::Error>>
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let slo_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'SLO Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("slo-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
               "targetPercentage", "windowDays", "windowType", "sliType",
               "sloStatus", "atRiskThresholdPercentage", "multiMonitorMode",
               "isEnabled", "isArchived", "deploymentsAllowed"
           ) VALUES ($1, $2, $2, 1, $3, 'Checkout SLO', $4, 99.9, 30, 'Rolling',
                     'MonitorAvailability', 'Healthy', 20.0, 'AllMonitors', TRUE, FALSE, TRUE)"#,
    )
    .bind(slo_id)
    .bind(now)
    .bind(project_id)
    .bind(format!("slo-obj-{}", slo_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "serviceLevelObjectiveId", "name", "shortWindowInMinutes", "longWindowInMinutes",
               "burnRateThreshold", "isEnabled", "shouldCreateIncident"
           ) VALUES ($1, $2, $2, 1, $3, $4, 'Fast Burn', 5, 60, 14.4, TRUE, TRUE)"#,
    )
    .bind(rule_id)
    .bind(now)
    .bind(project_id)
    .bind(slo_id)
    .execute(&pool)
    .await?;

    let rules = read_burn_rate_rules(&pool, project_id, &[slo_id]).await?;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].name.as_deref(), Some("Fast Burn"));
    assert_eq!(rules[0].burn_rate_threshold, Some(14.4));
    assert_eq!(rules[0].should_create_incident, Some(true));
    Ok(())
}
