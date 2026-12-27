//! A rule of the Rule Library in a test's project.

use super::TestResult;
use ou_domain_platform::security_rule_library::DetectionRuleLibraryEntry;
use sqlx::PgPool;
use uuid::Uuid;

/// Adds `entry` to `project` as the Dashboard adds it, to open an alert, and no case, for what it
/// finds: on its schedule, or as the events arrive.
pub async fn add_library_rule(
    pool: &PgPool,
    project: Uuid,
    entry: &DetectionRuleLibraryEntry,
    is_real_time: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml",
               "isEnabled", "isRealTime", "evaluationIntervalInMinutes", "groupByField",
               "distinctCountField", "matchCountThreshold", "shouldCreateAlert",
               "shouldCreateIncident", "shouldWriteDetectionFinding", "shouldCreateCase",
               "createdByActorType")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, true, $4, $5, $6, $7, $8, true, false, true,
                   false, 'System')"#,
    )
    .bind(project)
    .bind(&entry.title)
    .bind(&entry.sigma_rule_yaml)
    .bind(is_real_time)
    .bind(entry.evaluation_interval_in_minutes)
    .bind(&entry.group_by_field)
    .bind(&entry.distinct_count_field)
    .bind(entry.match_count_threshold)
    .execute(pool)
    .await?;
    Ok(())
}
