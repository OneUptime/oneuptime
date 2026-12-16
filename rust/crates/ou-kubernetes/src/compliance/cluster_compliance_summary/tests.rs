//! The pure cases of Node's `KubernetesClusterComplianceSummary.test.ts` (#9876): the
//! change mark, what storing a cluster's summary binds (the summary, when it was worked
//! out, when it is due again), the statements the route and the job run, and how the
//! clusters due are named and counted. Running the statements, and the job's loop over
//! them, is the server's.

use super::*;
use crate::compliance::api_types::{
    ComplianceRequirementStatus, KubernetesComplianceAcceptanceEntry,
    KubernetesComplianceFrameworkResponse,
};
use crate::compliance::finding::KubernetesComplianceObject;
use crate::compliance::framework::KubernetesComplianceFramework;
use crate::compliance::scoring::{
    KubernetesComplianceFrameworkResult, KubernetesComplianceRequirementResult,
};
use crate::compliance::summary::KUBERNETES_COMPLIANCE_SUMMARY_VERSION;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn now() -> DateTime<Utc> {
    "2026-11-19T12:00:00.000Z"
        .parse::<DateTime<Utc>>()
        .unwrap_or_default()
}

fn minutes_after(time: DateTime<Utc>, minutes: i64) -> DateTime<Utc> {
    time + Duration::minutes(minutes)
}

/// `collapsed(sql)`: the statement with its whitespace runs as one space.
fn collapsed(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `answer(clusterId, score, acceptances)`.
fn answer(
    cluster_id: &str,
    score: f64,
    acceptances: Vec<KubernetesComplianceAcceptanceEntry>,
) -> KubernetesComplianceResponse {
    KubernetesComplianceResponse {
        cluster_id: cluster_id.to_string(),
        kubernetes_version: Some("1.31".to_string()),
        standard_version: "1.31".to_string(),
        provider: None,
        is_managed_control_plane: false,
        pod_count: 4,
        pods_read: 4,
        template_count: Some(0),
        has_policy_objects: true,
        policy_engine: None,
        is_truncated: false,
        namespaces: Vec::new(),
        node_benchmark: None,
        frameworks: vec![KubernetesComplianceFrameworkResponse {
            result: KubernetesComplianceFrameworkResult {
                framework: KubernetesComplianceFramework::PssBaseline,
                full_name: "Pod Security Standards: Baseline".to_string(),
                scope: "Pods".to_string(),
                score: Some(score),
                is_turned_off: false,
                turned_off_requirements: Vec::new(),
                turned_off_namespaces: Vec::new(),
                workloads_evaluated: 3,
                workloads_passing: 2,
                workloads_from_templates: None,
                accepted_count: None,
                pods_not_read: 0,
                failing_by_namespace: BTreeMap::new(),
                requirements: vec![KubernetesComplianceRequirementResult {
                    requirement: "Privileged Containers".to_string(),
                    title: "Privileged Containers".to_string(),
                    status: ComplianceRequirementStatus::Failing,
                    not_evaluated_reason: None,
                    failing_count: 1,
                    findings: Vec::new(),
                    accepted: None,
                    accepted_count: None,
                    turned_off_namespaces: Vec::new(),
                }],
            },
            turned_off: Vec::new(),
            acceptances: Some(acceptances),
        }],
    }
}

// --- a scoring's change mark ---

#[test]
fn a_change_mark_is_when_the_cluster_is_due_and_when_its_inventory_changed_to_the_microsecond_in_utc(
) {
    let sql = collapsed(COMPLIANCE_SUMMARY_CHANGE_MARK_SQL);
    assert!(sql.contains(
        r#"to_char("complianceSummaryDueAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US')"#
    ));
    assert!(sql.contains(
        r#"COALESCE(to_char("inventoryChangedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US'), '-')"#
    ));
    // As Postgres writes it: microseconds, `-` for no change, no due time skipped.
    let due = "2026-11-19T11:40:00.123456Z".parse::<DateTime<Utc>>().ok();
    let changed = "2026-11-19T11:41:02.654321Z".parse::<DateTime<Utc>>().ok();
    assert_eq!(
        compliance_summary_change_mark(due, changed),
        "2026-11-19T11:40:00.123456|2026-11-19T11:41:02.654321"
    );
    assert_eq!(
        compliance_summary_change_mark(due, None),
        "2026-11-19T11:40:00.123456|-"
    );
    assert_eq!(compliance_summary_change_mark(None, None), "-");
}

#[test]
fn a_change_mark_is_read_from_the_clusters_row_alone() {
    assert_eq!(
        collapsed(READ_CHANGE_MARK_SQL),
        format!(
            r#"SELECT {} AS "changeMark" FROM "KubernetesCluster" WHERE "_id" = $1"#,
            collapsed(COMPLIANCE_SUMMARY_CHANGE_MARK_SQL)
        )
    );
}

// --- storing a cluster's summary ---

#[test]
fn storing_writes_the_summary_when_it_was_worked_out_and_when_it_is_due_again_in_one_statement_and_nothing_else(
) -> Result<(), String> {
    let cluster_id = "33333333-3333-4333-8333-333333333333";
    let compliance = answer(cluster_id, 64.0, Vec::new());
    let write = compliance_summary_to_store(cluster_id, &compliance, now());
    let summary = serde_json::to_value(&write.summary).map_err(|error| error.to_string())?;
    assert_eq!(
        summary["version"],
        json!(KUBERNETES_COMPLIANCE_SUMMARY_VERSION)
    );
    assert_eq!(summary["refreshedAt"], json!("2026-11-19T12:00:00.000Z"));
    assert_eq!(summary["frameworks"][0]["framework"], json!("PSS Baseline"));
    assert_eq!(summary["frameworks"][0]["score"], json!(64));
    assert_eq!(
        summary["frameworks"][0]["failingControls"],
        json!([{ "requirement": "Privileged Containers", "title": "Privileged Containers", "failingCount": 1 }])
    );
    let sql = collapsed(STORE_COMPLIANCE_SUMMARY_SQL);
    // Bookkeeping, no hooks: nobody changed the cluster, so updatedAt and version stay.
    assert!(sql.starts_with(r#"UPDATE "KubernetesCluster" SET "#));
    assert!(!sql.contains(r#""updatedAt""#));
    assert!(!sql.contains(r#""version""#));
    assert!(sql.contains(r#""complianceSummary" = $2::jsonb"#));
    assert!(sql.contains(r#""complianceSummaryRefreshedAt" = $3"#));
    assert!(sql.contains(&format!(
        r#""complianceSummaryDueAt" = CASE WHEN $4::text IS NOT NULL AND {} = $4::text THEN $5::timestamptz ELSE LEAST("complianceSummaryDueAt", $6::timestamptz) END"#,
        collapsed(COMPLIANCE_SUMMARY_CHANGE_MARK_SQL)
    )));
    assert!(sql.ends_with(r#"WHERE "_id" = $1"#));
    assert_eq!(
        serde_json::from_str::<Value>(&write.summary_json).map_err(|error| error.to_string())?,
        summary
    );
    assert_eq!(write.refreshed_at, now());
    // Nothing changed while it was scored: due by its max age.
    assert_eq!(
        write.next_due_at,
        get_kubernetes_compliance_summary_next_due_at(cluster_id, now(), &compliance)
    );
    assert!(write.next_due_at >= minutes_after(now(), 300));
    // Something did: due again within the refresh interval.
    assert_eq!(
        write.due_again_soon,
        minutes_after(now(), KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES)
    );
    Ok(())
}

#[test]
fn a_finding_it_accepts_that_expires_before_the_max_age_makes_it_due_then() {
    let expires_at = minutes_after(now(), 45);
    let acceptance = KubernetesComplianceAcceptanceEntry {
        id: "acceptance-1".to_string(),
        framework: KubernetesComplianceFramework::PssBaseline,
        requirement: Some("Privileged Containers".to_string()),
        object: KubernetesComplianceObject {
            kind: "DaemonSet".to_string(),
            namespace: "kube-system".to_string(),
            name: "cilium".to_string(),
        },
        note: "Programs the node's network.".to_string(),
        accepted_at: None,
        accepted_by: None,
        expires_at: Some(expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        is_expired: false,
        is_on_cluster: true,
    };
    let write = compliance_summary_to_store("c", &answer("c", 70.0, vec![acceptance]), now());
    assert_eq!(write.next_due_at, expires_at);
}

#[test]
fn with_no_change_mark_the_cluster_stays_due_within_the_refresh_interval() {
    // The CASE asks `$4::text IS NOT NULL` first: no mark, no max age.
    assert!(collapsed(STORE_COMPLIANCE_SUMMARY_SQL).contains("CASE WHEN $4::text IS NOT NULL AND"));
}

#[test]
fn after_a_persons_read_a_failed_write_is_logged_and_the_read_goes_on() {
    assert_eq!(
        store_quietly_error_message("c", "connection reset"),
        "Kubernetes compliance summary of cluster c was not stored: connection reset"
    );
    assert_eq!(
        refresh_error_message("c", "inventory read timed out"),
        "Kubernetes compliance summary of cluster c could not be worked out: inventory read timed out"
    );
}

// --- the clusters due ---

#[test]
fn the_clusters_due_are_read_from_sql_due_by_now_the_one_due_longest_first_at_most_the_limit() {
    assert_eq!(
        collapsed(FIND_DUE_CLUSTERS_SQL),
        r#"SELECT "_id", "projectId", "name", "clusterIdentifier", "provider" FROM "KubernetesCluster" WHERE "isArchived" = false AND "deletedAt" IS NULL AND "complianceSummaryDueAt" <= $1 ORDER BY "complianceSummaryDueAt" LIMIT $2"#
    );
    // Fewer than the limit: all of them, so nothing else is counted.
    assert_eq!(due_cluster_count(2, 10, None), 2);
}

#[test]
fn when_they_fill_the_run_it_counts_how_many_are_due_in_all() {
    assert_eq!(due_cluster_count(2, 2, Some(4200)), 4200);
    assert_eq!(due_cluster_count(2, 2, Some(1)), 2);
    assert_eq!(
        collapsed(COUNT_DUE_CLUSTERS_SQL),
        r#"SELECT count(*) AS "dueCount" FROM "KubernetesCluster" WHERE "isArchived" = false AND "deletedAt" IS NULL AND "complianceSummaryDueAt" <= $1"#
    );
    assert_eq!(MAX_SUMMARIES_PER_RUN, 100);
    // A cluster with no name is named by its identifier.
    let cluster = to_compliance_summary_cluster(&DueClusterRow {
        id: "id-2".to_string(),
        project_id: "project".to_string(),
        name: None,
        cluster_identifier: Some("arn:eks:prod".to_string()),
        provider: None,
    });
    assert_eq!(cluster.name, "arn:eks:prod");
    assert_eq!(cluster.project_id, "project");
}

#[test]
fn a_cluster_with_neither_name_nor_identifier_is_named_by_its_id() {
    let cluster = to_compliance_summary_cluster(&DueClusterRow {
        id: "44444444-4444-4444-8444-444444444444".to_string(),
        ..DueClusterRow::default()
    });
    assert_eq!(cluster.name, "44444444-4444-4444-8444-444444444444");
    assert_eq!(cluster.provider, None);
}
