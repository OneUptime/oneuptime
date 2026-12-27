//! Domain-engine-backed `17.x` data migration implementations (`ou-app`):
//!
//! - `MoveMonitorsOffRetiredCloudMetrics`
//! - `MoveChartsAndSlosOffRetiredCloudMetrics`
//! - `UpgradeLibraryRuleCopies` / `UpgradeLibraryRuleCopiesForHashedAddresses`
//! - `AddSensitiveFileRuleToScannersPolicies`
//! - `AddSensitiveFileServedToRecommendedRules`
//! - `WorkOutMonitorsPausedByIncidents`
//! - `LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime`
//! - `MergeBackExceptionsSplitByFailedLookups`

use chrono::{SecondsFormat, Utc};
use ou_cache::DistributedLock;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, InteractionProps};
use ou_domain_core::retired_cloud_metrics::job::{move_charts_and_slos, move_monitors};
use ou_domain_incidents::monitor_pause::{give_monitors_back, sync_monitors, LetGo};
use ou_domain_platform::security_automatic_response::rules::run_in_real_time;
use ou_domain_platform::security_rule_library::{
    build_detection_rule_from_library, find_rule_of_library_entry, is_rule_from_library_entry,
    library_rule_by_id, recommended_library_rules, DetectionRuleLibraryEntry,
    ProjectDetectionRuleState,
};
use ou_telemetry_jobs::merge_back_splits::{
    sweep, DefaultMergeBackSplitsEnvironment, MERGE_BACK_SPLITS_JOB_NAME,
    MERGE_BACK_SPLITS_MIGRATION_NAME,
};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const SCANNING_FOR_SENSITIVE_FILES_RULE_ID: &str = "37aac329-ce8b-4ced-9255-4ae49d564451";
const SENSITIVE_FILE_SERVED_RULE_ID: &str = "fe1afb71-1434-444c-8091-baa8f5b83d1f";
const MERGE_BACK_MIGRATION_BUDGET: Duration = Duration::from_secs(2 * 60);
const PAGE_SIZE: i64 = 500;
const FIRST_ID: Uuid = Uuid::nil();

/// One Rule Library copy upgrade (`DETECTION_RULE_LIBRARY_UPGRADES`).
#[derive(Debug, Clone, Copy)]
struct DetectionRuleLibraryUpgrade {
    id: &'static str,
    why: &'static str,
    previous_description: &'static str,
    previous_sigma_rule_yaml: &'static str,
    previous_group_by_field: Option<&'static str>,
}

const DETECTION_RULE_LIBRARY_UPGRADES: &[DetectionRuleLibraryUpgrade] = &[
    DetectionRuleLibraryUpgrade {
        id: "2917bec0-2331-4e59-bdd4-a81211529156",
        why: "Burst of access-denied API calls leaves OneUptime's own reads of a connected AWS account out (#10427)",
        previous_description: "Twenty or more AWS API calls denied for one identity within ten minutes: someone probing what a stolen key can do.",
        previous_sigma_rule_yaml: "title: Burst of access-denied API calls\nid: 2917bec0-2331-4e59-bdd4-a81211529156\ndescription: Many AWS API calls denied for one identity.\nlevel: medium\ntags:\n  - attack.discovery\n  - attack.t1580\ndetection:\n  selection:\n    errorCode:\n      - AccessDenied\n      - UnauthorizedOperation\n      - Client.UnauthorizedOperation\n  condition: selection\n",
        previous_group_by_field: None,
    },
    DetectionRuleLibraryUpgrade {
        id: "7c8121cd-87ff-4e1c-bd5e-b1c3ab130737",
        why: "A sensitive bucket was made public reads a public access block taken off by CloudTrail's name for it, DeleteBucketPublicAccessBlock",
        previous_description: "The policy or ACL of a bucket Data Security found sensitive data in was changed, or its public access block removed: the changes that open a bucket to the internet.",
        previous_sigma_rule_yaml: "title: A sensitive bucket was made public\nid: 7c8121cd-87ff-4e1c-bd5e-b1c3ab130737\ndescription: The policy or ACL of a bucket that holds sensitive data changed, or its public access block was removed.\nlevel: high\ntags:\n  - attack.collection\n  - attack.t1530\ndetection:\n  selection:\n    oneuptime.signal: data-security.store-change\n    oneuptime.cloud.operation:\n      - s3:PutBucketPolicy\n      - s3:PutBucketAcl\n      - s3:DeletePublicAccessBlock\n    statusName: Success\n  condition: selection\n",
        previous_group_by_field: None,
    },
    DetectionRuleLibraryUpgrade {
        id: "6e7a4f92-2d3b-4b31-9a55-1f0c8e7d4a10",
        why: "OpenStack failed logins burst counts a sign-in whose address a Hash scrub rule hid, per its real address (#10773)",
        previous_description: "Ten or more failed sign-ins to Keystone from one address within five minutes: someone guessing passwords, or something using a password that has changed.",
        previous_sigma_rule_yaml: "title: OpenStack failed logins burst\nid: 6e7a4f92-2d3b-4b31-9a55-1f0c8e7d4a10\ndescription: Many failed Keystone sign-ins from one address in a short time.\nlevel: medium\ntags:\n  - attack.credential_access\n  - attack.t1110\ndetection:\n  selection:\n    openstack.audit.event_type: identity.authenticate\n    openstack.audit.outcome: failure\n  condition: selection\n",
        previous_group_by_field: Some("openstack.audit.initiator_address"),
    },
    DetectionRuleLibraryUpgrade {
        id: "c94e1b77-8a26-4d57-b2f1-0ea3f6d81c22",
        why: "OpenStack admin credential used from a new address sees an address a Hash scrub rule hid, as its real address (#10773)",
        previous_description: "The admin account was used from an address it had not used in thirty days: a sign-in, a change or a call through the audit filter. If it is not someone you know, its password is somewhere it should not be. Add your other administrators to the rule's list.",
        previous_sigma_rule_yaml: "title: OpenStack admin credential used from a new address\nid: c94e1b77-8a26-4d57-b2f1-0ea3f6d81c22\ndescription: The first use of the admin account from an address in thirty days.\nlevel: high\ntags:\n  - attack.initial_access\n  - attack.t1078\ncorrelation:\n  type: new_value\n  rules:\n    - openstack_admin_used\n  group-by:\n    - principalUser\n  timespan: 30d\n  condition:\n    field: openstack.audit.initiator_address\n---\ntitle: OpenStack admin account used\nname: openstack_admin_used\ndetection:\n  selection:\n    openstack.audit.outcome: success\n    openstack.audit.initiator_name:\n      - admin\n  condition: selection\n",
        previous_group_by_field: None,
    },
];

pub(super) async fn run_17x_domain_migration(
    name: &str,
    deps: &ExecutorDeps,
    locks: &Arc<dyn DistributedLock>,
) -> Option<Result<(), String>> {
    match name {
        "MoveMonitorsOffRetiredCloudMetrics" => Some(
            move_monitors(deps, Utc::now(), true)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string()),
        ),
        "MoveChartsAndSlosOffRetiredCloudMetrics" => Some(
            move_charts_and_slos(deps, Utc::now(), true)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string()),
        ),
        "UpgradeLibraryRuleCopies" | "UpgradeLibraryRuleCopiesForHashedAddresses" => {
            Some(upgrade_library_rule_copies(&deps.pool, name).await)
        }
        "AddSensitiveFileRuleToScannersPolicies" => {
            Some(add_sensitive_file_rule_to_scanners_policies(deps, locks).await)
        }
        "AddSensitiveFileServedToRecommendedRules" => {
            Some(add_sensitive_file_served_to_recommended_rules(deps, locks).await)
        }
        "WorkOutMonitorsPausedByIncidents" => {
            Some(work_out_monitors_paused_by_incidents(deps).await)
        }
        "LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime" => {
            Some(leave_time_of_monitors_paused_for_maintenance_out_of_uptime(deps).await)
        }
        "MergeBackExceptionsSplitByFailedLookups" => {
            merge_back_exceptions_split_by_failed_lookups(deps).await;
            Some(Ok(()))
        }
        _ => None,
    }
}

/// `MergeBackExceptionsSplitByFailedLookups` (`#11113`): as much of the sweep as its time holds.
/// It never fails the upgrade: what it did not get to is the job's, from where this stopped.
async fn merge_back_exceptions_split_by_failed_lookups(deps: &ExecutorDeps) {
    let environment = DefaultMergeBackSplitsEnvironment::new(deps);
    let deadline = JobDeadline::with_timeout(MERGE_BACK_MIGRATION_BUDGET);
    if let Err(err) = sweep(&environment, &deadline, Some(MERGE_BACK_MIGRATION_BUDGET)).await {
        tracing::error!(
            "{MERGE_BACK_SPLITS_MIGRATION_NAME}: the sweep stopped, and {MERGE_BACK_SPLITS_JOB_NAME} goes on from where it did: {err}"
        );
    }
}

/// Normalizes a Sigma YAML string for exact line-by-line equality, ignoring
/// CRLF vs LF, trailing spaces per line, and leading/trailing blank lines
/// (`DetectionRuleLibraryUpgrades.isSameRuleYaml`).
pub(crate) fn is_same_rule_yaml(a: &str, b: &str) -> bool {
    let normalize = |yaml: &str| -> Vec<String> {
        let joined = yaml
            .replace("\r\n", "\n")
            .split('\n')
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        joined.trim().split('\n').map(str::to_string).collect()
    };
    normalize(a) == normalize(b)
}

async fn upgrade_library_rule_copies(pool: &PgPool, migration_name: &str) -> Result<(), String> {
    let mut total_upgraded: usize = 0;

    for upgrade in DETECTION_RULE_LIBRARY_UPGRADES {
        let Some(entry) = library_rule_by_id(upgrade.id) else {
            continue;
        };
        let is_yaml_fixed =
            !is_same_rule_yaml(&entry.sigma_rule_yaml, upgrade.previous_sigma_rule_yaml);
        let is_group_by_fixed = upgrade
            .previous_group_by_field
            .is_some_and(|prev| prev != entry.group_by_field.as_deref().unwrap_or(""));
        if !is_yaml_fixed && !is_group_by_fixed {
            continue;
        }

        let needle = format!("%id: {}%", upgrade.id);
        let mut after = FIRST_ID;
        let mut upgraded_for_rule: usize = 0;

        loop {
            let rows = sqlx::query(
                r#"SELECT "_id", "sigmaRuleYaml", "description", "groupByField"
                   FROM "DetectionRule"
                   WHERE "deletedAt" IS NULL
                     AND "sigmaRuleYaml" LIKE $1
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT 200"#,
            )
            .bind(&needle)
            .bind(after)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?;

            if rows.is_empty() {
                break;
            }
            let page_len = rows.len();

            for row in rows {
                let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
                after = id;
                let yaml: String = row
                    .try_get::<Option<String>, _>("sigmaRuleYaml")
                    .map_err(|err| err.to_string())?
                    .unwrap_or_default();
                if !is_same_rule_yaml(&yaml, upgrade.previous_sigma_rule_yaml) {
                    continue;
                }
                let description: String = row
                    .try_get::<Option<String>, _>("description")
                    .map_err(|err| err.to_string())?
                    .unwrap_or_default();
                let group_by: String = row
                    .try_get::<Option<String>, _>("groupByField")
                    .map_err(|err| err.to_string())?
                    .unwrap_or_default();

                let new_yaml = if is_yaml_fixed {
                    Some(entry.sigma_rule_yaml.as_str())
                } else {
                    None
                };
                let new_description =
                    if is_yaml_fixed && description.trim() == upgrade.previous_description.trim() {
                        Some(entry.description.as_str())
                    } else {
                        None
                    };
                let new_group_by = if is_group_by_fixed
                    && upgrade.previous_group_by_field == Some(group_by.as_str())
                {
                    Some(entry.group_by_field.as_deref().unwrap_or(""))
                } else {
                    None
                };

                if new_yaml.is_none() && new_description.is_none() && new_group_by.is_none() {
                    continue;
                }

                if let Err(err) = sqlx::query(
                    r#"UPDATE "DetectionRule"
                       SET "sigmaRuleYaml" = COALESCE($2, "sigmaRuleYaml"),
                           "description" = COALESCE($3, "description"),
                           "groupByField" = COALESCE($4, "groupByField"),
                           "updatedAt" = now(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(new_yaml)
                .bind(new_description)
                .bind(new_group_by)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        %id,
                        why = upgrade.why,
                        error = %err,
                        "{migration_name}: could not upgrade copy of library rule"
                    );
                } else {
                    upgraded_for_rule += 1;
                }
            }

            if page_len < 200 {
                break;
            }
        }

        if upgraded_for_rule > 0 {
            tracing::info!(
                "{migration_name}: {upgraded_for_rule} copy/copies of library rule {} upgraded ({}).",
                upgrade.id,
                upgrade.why
            );
            total_upgraded += upgraded_for_rule;
        }
    }

    tracing::info!("{migration_name}: upgraded {total_upgraded} Rule Library copy/copies.");
    Ok(())
}

async fn add_sensitive_file_rule_to_scanners_policies(
    deps: &ExecutorDeps,
    locks: &Arc<dyn DistributedLock>,
) -> Result<(), String> {
    let mut after = FIRST_ID;
    let mut projects: usize = 0;

    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId"
               FROM "SecurityAutomaticResponsePolicy"
               WHERE "kind" = 'Scanners'
                 AND "mode" IN ('TrialRun', 'On')
                 AND "deletedAt" IS NULL
                 AND "projectId" IS NOT NULL
                 AND "projectId" > $1
               ORDER BY "projectId" ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;

        if project_ids.is_empty() {
            break;
        }
        let page_len = project_ids.len();

        for project_id in project_ids {
            after = project_id;
            let lock_key = format!("AddSensitiveFileRuleToScannersPolicies:{project_id}");
            let token = locks
                .acquire(&lock_key, Duration::from_secs(60))
                .await
                .ok()
                .flatten();

            run_in_real_time(
                &deps.service,
                project_id,
                "Scanners",
                Some(&[SCANNING_FOR_SENSITIVE_FILES_RULE_ID]),
            )
            .await;

            if let Some(token) = token {
                let _ = locks.release(&token).await;
            }
            projects += 1;
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    tracing::info!(
        "AddSensitiveFileRuleToScannersPolicies: processed {projects} project(s) with active Scanners policy."
    );
    Ok(())
}

/// Pure port of `hasEveryOtherRecommendedRuleOn`.
pub(crate) fn has_every_other_recommended_rule_on(
    rules: &[ProjectDetectionRuleState],
    excluded_ids: &[&str],
) -> bool {
    let others: Vec<&DetectionRuleLibraryEntry> = recommended_library_rules()
        .into_iter()
        .filter(|entry| !excluded_ids.contains(&entry.id.as_str()))
        .collect();
    if others.is_empty() {
        return false;
    }
    others.into_iter().all(|entry| {
        rules.iter().any(|rule| {
            rule.is_enabled
                && is_rule_from_library_entry(Some(&rule.name), Some(&rule.sigma_rule_yaml), entry)
        })
    })
}

async fn add_sensitive_file_served_to_recommended_rules(
    deps: &ExecutorDeps,
    locks: &Arc<dyn DistributedLock>,
) -> Result<(), String> {
    let Some(entry) = library_rule_by_id(SENSITIVE_FILE_SERVED_RULE_ID) else {
        return Err(format!(
            "AddSensitiveFileServedToRecommendedRules: {SENSITIVE_FILE_SERVED_RULE_ID} not found in Rule Library"
        ));
    };
    if !entry.recommended {
        return Err(format!(
            "AddSensitiveFileServedToRecommendedRules: {} is not marked recommended",
            entry.id
        ));
    }

    let Some(sibling) = recommended_library_rules()
        .into_iter()
        .find(|candidate| candidate.id != entry.id)
    else {
        return Ok(());
    };
    let yaml_pattern = format!("%id: {}%", sibling.id);
    let sibling_name = sibling.title.trim().to_ascii_lowercase();

    let rule_table = find_table("DetectionRule")
        .ok_or_else(|| "DetectionRule table metadata missing".to_string())?;
    let root = InteractionProps::root();
    let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

    let mut after = FIRST_ID;
    let mut added: usize = 0;
    let mut already_has: usize = 0;
    let mut chose_own_set: usize = 0;
    let mut failed: usize = 0;

    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId"
               FROM "DetectionRule"
               WHERE "projectId" > $1
                 AND "deletedAt" IS NULL
                 AND "isEnabled" = true
                 AND ("sigmaRuleYaml" LIKE $2 OR lower(btrim("name")) = $3)
               ORDER BY "projectId" ASC
               LIMIT $4"#,
        )
        .bind(after)
        .bind(&yaml_pattern)
        .bind(&sibling_name)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;

        if project_ids.is_empty() {
            break;
        }
        let page_len = project_ids.len();

        for project_id in project_ids {
            after = project_id;
            let lock_key = format!("AddSensitiveFileServedToRecommendedRules:{project_id}");
            let token = locks
                .acquire(&lock_key, Duration::from_secs(60))
                .await
                .ok()
                .flatten();

            let outcome: Result<(), String> = async {
                let rows = sqlx::query(
                    r#"SELECT "_id", "name", "sigmaRuleYaml", "isEnabled"
                       FROM "DetectionRule"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                       LIMIT 10000"#,
                )
                .bind(project_id)
                .fetch_all(&deps.pool)
                .await
                .map_err(|err| err.to_string())?;

                let rules: Vec<ProjectDetectionRuleState> = rows
                    .into_iter()
                    .filter_map(|row| {
                        let id: Uuid = row.try_get("_id").ok()?;
                        let name: String = row
                            .try_get::<Option<String>, _>("name")
                            .ok()?
                            .unwrap_or_default();
                        let sigma_rule_yaml: String = row
                            .try_get::<Option<String>, _>("sigmaRuleYaml")
                            .ok()?
                            .unwrap_or_default();
                        let is_enabled: bool = row
                            .try_get::<Option<bool>, _>("isEnabled")
                            .ok()?
                            .unwrap_or(false);
                        Some(ProjectDetectionRuleState {
                            id: id.to_string(),
                            name,
                            sigma_rule_yaml,
                            is_enabled,
                            added_by_oneuptime_at: None,
                        })
                    })
                    .collect();

                if find_rule_of_library_entry(&rules, entry).is_some() {
                    already_has += 1;
                    return Ok(());
                }
                if !has_every_other_recommended_rule_on(&rules, &[entry.id.as_str()]) {
                    chose_own_set += 1;
                    return Ok(());
                }

                let mut data = build_detection_rule_from_library(project_id, entry);
                data.insert("addedByOneUptimeAt".to_string(), json!(now_iso));
                deps.service
                    .create_with(rule_table, CreateBy::new(data, root.clone()))
                    .await
                    .map_err(|err| err.to_string())?;
                added += 1;
                Ok(())
            }
            .await;

            if let Some(token) = token {
                let _ = locks.release(&token).await;
            }
            if let Err(err) = outcome {
                failed += 1;
                tracing::error!(
                    %project_id,
                    error = %err,
                    "AddSensitiveFileServedToRecommendedRules: could not add rule to project"
                );
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    tracing::info!(
        "AddSensitiveFileServedToRecommendedRules: added={added}, already_has={already_has}, chose_own_set={chose_own_set}, failed={failed}."
    );
    Ok(())
}

async fn work_out_monitors_paused_by_incidents(deps: &ExecutorDeps) -> Result<(), String> {
    let mut paused: Vec<(Uuid, Uuid)> = Vec::new();
    let mut after = FIRST_ID;

    loop {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId"
               FROM "Monitor"
               WHERE "disableActiveMonitoringBecauseOfManualIncident" = true
                 AND "deletedAt" IS NULL
                 AND "projectId" IS NOT NULL
                 AND "_id" > $1
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();
        if let Some(&(last, _)) = rows.last() {
            after = last;
        }
        paused.extend(rows);
        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    let mut worked_out: usize = 0;
    for &(monitor_id, project_id) in &paused {
        match give_monitors_back(
            &deps.service,
            &deps.pool,
            project_id,
            &[monitor_id],
            LetGo::Incident { starts_at: None },
        )
        .await
        {
            Ok(()) => worked_out += 1,
            Err(err) => {
                tracing::error!(
                    %project_id,
                    %monitor_id,
                    error = %err,
                    "WorkOutMonitorsPausedByIncidents: could not work out monitor"
                );
            }
        }
    }

    tracing::info!(
        "WorkOutMonitorsPausedByIncidents: worked out {worked_out} of {} monitor(s) paused by manual incidents.",
        paused.len()
    );
    Ok(())
}

async fn leave_time_of_monitors_paused_for_maintenance_out_of_uptime(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    let mut paused: Vec<(Uuid, Uuid)> = Vec::new();
    let mut after = FIRST_ID;

    loop {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId"
               FROM "Monitor"
               WHERE "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = true
                 AND "deletedAt" IS NULL
                 AND "projectId" IS NOT NULL
                 AND "_id" > $1
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();
        if let Some(&(last, _)) = rows.last() {
            after = last;
        }
        paused.extend(rows);
        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    let mut worked_out: usize = 0;
    for &(monitor_id, project_id) in &paused {
        match sync_monitors(&deps.service, &deps.pool, project_id, &[monitor_id]).await {
            Ok(()) => worked_out += 1,
            Err(err) => {
                tracing::error!(
                    %project_id,
                    %monitor_id,
                    error = %err,
                    "LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime: could not work out monitor"
                );
            }
        }
    }

    tracing::info!(
        "LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime: worked out {worked_out} of {} monitor(s) paused by scheduled maintenance.",
        paused.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_domain_platform::security_automatic_response::rules::library_rule_templates;

    #[test]
    fn rule_yaml_equality_ignores_crlf_trailing_spaces_and_outer_blanks() {
        assert!(is_same_rule_yaml(
            "\n  title: Test   \r\n  level: high\r\n\n",
            "  title: Test\n  level: high"
        ));
        assert!(!is_same_rule_yaml(
            "title: Test\nlevel: high",
            "title: Test\nlevel: medium"
        ));
    }

    #[test]
    fn every_library_upgrade_target_exists_and_changes_something() {
        for upgrade in DETECTION_RULE_LIBRARY_UPGRADES {
            let entry = library_rule_by_id(upgrade.id);
            assert!(
                entry.is_some(),
                "library rule {} missing from embedded Rule Library",
                upgrade.id
            );
            if let Some(entry) = entry {
                let yaml_changed =
                    !is_same_rule_yaml(&entry.sigma_rule_yaml, upgrade.previous_sigma_rule_yaml);
                let group_by_changed = upgrade
                    .previous_group_by_field
                    .is_some_and(|prev| prev != entry.group_by_field.as_deref().unwrap_or(""));
                assert!(
                    yaml_changed || group_by_changed,
                    "upgrade {} must change YAML or groupByField",
                    upgrade.id
                );
            }
        }
    }

    #[test]
    fn sensitive_file_rules_exist_in_embedded_library_and_scanners_templates() {
        let served = library_rule_by_id(SENSITIVE_FILE_SERVED_RULE_ID);
        assert!(served.is_some_and(|e| e.recommended));

        assert!(library_rule_templates("Scanners")
            .iter()
            .any(|t| t.id == SCANNING_FOR_SENSITIVE_FILES_RULE_ID));
    }

    #[test]
    fn recommended_rollout_predicate_requires_every_other_recommended_rule_enabled() {
        let mut all_others: Vec<ProjectDetectionRuleState> = recommended_library_rules()
            .into_iter()
            .filter(|e| e.id != SENSITIVE_FILE_SERVED_RULE_ID)
            .map(|e| ProjectDetectionRuleState {
                id: Uuid::new_v4().to_string(),
                name: e.title.clone(),
                sigma_rule_yaml: e.sigma_rule_yaml.clone(),
                is_enabled: true,
                added_by_oneuptime_at: None,
            })
            .collect();
        assert!(has_every_other_recommended_rule_on(
            &all_others,
            &[SENSITIVE_FILE_SERVED_RULE_ID]
        ));

        if let Some(first) = all_others.first_mut() {
            first.is_enabled = false;
        }
        assert!(!has_every_other_recommended_rule_on(
            &all_others,
            &[SENSITIVE_FILE_SERVED_RULE_ID]
        ));
    }

    #[tokio::test]
    async fn upgrade_rule_library_copies_rewrites_matching_rows_and_handles_dead_pool(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        assert!(upgrade_library_rule_copies(&dead_pool, "TestUpgrade")
            .await
            .is_err());

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RuleUpg', 'rule-upg')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;

        // Seed a DetectionRule row whose sigmaRuleYaml & description match DETECTION_RULE_LIBRARY_UPGRADES[0]
        if let Some(first_upg) = DETECTION_RULE_LIBRARY_UPGRADES.first() {
            if let Some(entry) = library_rule_by_id(first_upg.id) {
                let rule_id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "description", "sigmaRuleYaml", "groupByField", "isEnabled")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, true)"#,
                )
                .bind(rule_id)
                .bind(project_id)
                .bind(&entry.title)
                .bind(first_upg.previous_description)
                .bind(first_upg.previous_sigma_rule_yaml)
                .bind(first_upg.previous_group_by_field)
                .execute(&pool)
                .await?;
                upgrade_library_rule_copies(&pool, "TestUpgrade").await?;
                let updated_yaml: String = sqlx::query_scalar(
                    r#"SELECT "sigmaRuleYaml" FROM "DetectionRule" WHERE "_id" = $1"#,
                )
                .bind(rule_id)
                .fetch_one(&pool)
                .await?;
                assert_eq!(updated_yaml, entry.sigma_rule_yaml);
            }
        }

        // Seed 3 projects for AddSensitiveFileServedToRecommendedRules:
        // p_add: has all recommended rules EXCEPT sensitive-file-served -> adds it!
        // p_has: already has ALL recommended rules -> already_has!
        // p_own: has only 1 sibling rule -> chose_own_set!
        let p_add = Uuid::new_v4();
        let p_has = Uuid::new_v4();
        let p_own = Uuid::new_v4();
        for (pid, name, slug) in [
            (p_add, "ProjAdd", "proj-add"),
            (p_has, "ProjHas", "proj-has"),
            (p_own, "ProjOwn", "proj-own"),
        ] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
            )
            .bind(pid)
            .bind(name)
            .bind(slug)
            .execute(&pool)
            .await?;
        }
        let recommended = recommended_library_rules();
        for entry in &recommended {
            if entry.id != SENSITIVE_FILE_SERVED_RULE_ID {
                sqlx::query(
                    r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled")
                       VALUES ($1, 1, $2, $3, $4, true)"#,
                )
                .bind(Uuid::new_v4())
                .bind(p_add)
                .bind(&entry.title)
                .bind(&entry.sigma_rule_yaml)
                .execute(&pool)
                .await?;
            }
            sqlx::query(
                r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled")
                   VALUES ($1, 1, $2, $3, $4, true)"#,
            )
            .bind(Uuid::new_v4())
            .bind(p_has)
            .bind(&entry.title)
            .bind(&entry.sigma_rule_yaml)
            .execute(&pool)
            .await?;
        }
        if let Some(sibling) = recommended
            .iter()
            .find(|e| e.id != SENSITIVE_FILE_SERVED_RULE_ID)
        {
            sqlx::query(
                r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled")
                   VALUES ($1, 1, $2, $3, $4, true)"#,
            )
            .bind(Uuid::new_v4())
            .bind(p_own)
            .bind(&sibling.title)
            .bind(&sibling.sigma_rule_yaml)
            .execute(&pool)
            .await?;
        }

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let cache = Arc::new(LocalCacheBackend::new(32));
        let locks: Arc<dyn DistributedLock> = Arc::clone(&cache) as Arc<dyn DistributedLock>;
        let deps = ExecutorDeps::new(pool.clone(), service, cache);
        add_sensitive_file_served_to_recommended_rules(&deps, &locks).await?;

        let add_count: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DetectionRule" WHERE "projectId" = $1"#)
                .bind(p_add)
                .fetch_one(&pool)
                .await?;
        assert_eq!(add_count as usize, recommended.len());

        // Exercise dead-pool error paths cleanly
        let dead_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let dead_deps = ExecutorDeps::new(
            dead_pool.clone(),
            dead_service,
            Arc::new(LocalCacheBackend::new(8)),
        );
        assert!(
            add_sensitive_file_rule_to_scanners_policies(&dead_deps, &locks)
                .await
                .is_err()
        );
        assert!(
            add_sensitive_file_served_to_recommended_rules(&dead_deps, &locks)
                .await
                .is_err()
        );
        assert!(work_out_monitors_paused_by_incidents(&dead_deps)
            .await
            .is_err());
        assert!(
            leave_time_of_monitors_paused_for_maintenance_out_of_uptime(&dead_deps)
                .await
                .is_err()
        );
        Ok(())
    }
}
