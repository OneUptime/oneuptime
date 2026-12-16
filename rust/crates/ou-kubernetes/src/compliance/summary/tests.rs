//! Node's `KubernetesComplianceSummary.test.ts` (#9876): what the summary on each
//! cluster's record keeps of the answer its own Compliance page draws, how it is read
//! back, when it is due again if nothing changes (#12345), and how fresh the page says
//! it is.

use super::*;
use crate::compliance::api_types::KubernetesComplianceAcceptanceEntry;
use crate::compliance::finding::KubernetesComplianceObject;
use crate::compliance::framework::KubernetesComplianceFramework;
use crate::compliance::scoring::KubernetesComplianceFrameworkResult;
use serde_json::json;
use std::collections::BTreeMap;

fn requirement(
    id: &str,
    status: ComplianceRequirementStatus,
    failing_count: u64,
) -> KubernetesComplianceRequirementResult {
    KubernetesComplianceRequirementResult {
        requirement: id.to_string(),
        title: format!("Title of {id}"),
        status,
        not_evaluated_reason: None,
        failing_count,
        findings: Vec::new(),
        accepted: None,
        accepted_count: None,
        turned_off_namespaces: Vec::new(),
    }
}

/// `framework({ framework, ...data })`: the defaults, then what `data` sets.
fn framework(
    name: KubernetesComplianceFramework,
    data: impl FnOnce(&mut KubernetesComplianceFrameworkResponse),
) -> KubernetesComplianceFrameworkResponse {
    let mut response = KubernetesComplianceFrameworkResponse {
        result: KubernetesComplianceFrameworkResult {
            framework: name,
            full_name: format!("{} in full", name.as_str()),
            scope: "Pods".to_string(),
            score: Some(50.0),
            is_turned_off: false,
            turned_off_requirements: Vec::new(),
            turned_off_namespaces: Vec::new(),
            workloads_evaluated: 10,
            workloads_passing: 7,
            workloads_from_templates: Some(2),
            accepted_count: Some(1),
            pods_not_read: 0,
            failing_by_namespace: BTreeMap::new(),
            requirements: vec![
                requirement(
                    "Privileged Containers",
                    ComplianceRequirementStatus::Failing,
                    3,
                ),
                requirement("Host Namespaces", ComplianceRequirementStatus::Passing, 0),
                requirement("Capabilities", ComplianceRequirementStatus::NotEvaluated, 0),
                requirement("Host Ports", ComplianceRequirementStatus::TurnedOff, 0),
                requirement("HostPath Volumes", ComplianceRequirementStatus::Failing, 1),
            ],
        },
        turned_off: Vec::new(),
        acceptances: None,
    };
    data(&mut response);
    response
}

fn compliance(
    frameworks: Vec<KubernetesComplianceFrameworkResponse>,
) -> KubernetesComplianceResponse {
    KubernetesComplianceResponse {
        cluster_id: "cluster-1".to_string(),
        kubernetes_version: Some("1.31".to_string()),
        standard_version: "1.31".to_string(),
        provider: Some("EKS".to_string()),
        is_managed_control_plane: true,
        pod_count: 120,
        pods_read: 120,
        template_count: Some(2),
        has_policy_objects: true,
        policy_engine: None,
        is_truncated: false,
        namespaces: Vec::new(),
        node_benchmark: None,
        frameworks,
    }
}

fn refreshed_at() -> DateTime<Utc> {
    "2026-11-19T12:00:00.000Z"
        .parse::<DateTime<Utc>>()
        .unwrap_or_default()
}

fn minutes_after(time: DateTime<Utc>, minutes: i64) -> DateTime<Utc> {
    time + chrono::Duration::minutes(minutes)
}

fn minutes_until(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    (to.timestamp_millis() - from.timestamp_millis()) as f64 / 60_000.0
}

fn summary() -> KubernetesComplianceSummary {
    summarize_kubernetes_compliance(
        &compliance(vec![
            framework(KubernetesComplianceFramework::PssBaseline, |_| {}),
            framework(KubernetesComplianceFramework::PssRestricted, |data| {
                data.result.score = Some(20.0);
                data.result.workloads_evaluated = 12;
            }),
            framework(KubernetesComplianceFramework::CisKubernetes, |data| {
                data.result.is_turned_off = true;
                data.result.score = Some(90.0);
            }),
        ]),
        refreshed_at(),
    )
}

fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

// --- a cluster's answer, as its summary keeps it ---

#[test]
fn each_frameworks_score_controls_workloads_and_accepted_findings() -> Result<(), String> {
    let summary = summary();
    assert_eq!(summary.version, KUBERNETES_COMPLIANCE_SUMMARY_VERSION);
    assert_eq!(summary.refreshed_at, "2026-11-19T12:00:00.000Z");
    assert_eq!(summary.kubernetes_version.as_deref(), Some("1.31"));
    assert_eq!(summary.pod_count, 120);
    assert_eq!(
        to_json(summary.frameworks.first().ok_or("the first framework")?),
        json!({
            "framework": "PSS Baseline",
            "fullName": "PSS Baseline in full",
            "score": 50,
            "isTurnedOff": false,
            "controlsEvaluated": 3,
            "controlsPassing": 1,
            "controlsNotEvaluated": 1,
            "workloadsEvaluated": 10,
            "workloadsPassing": 7,
            "workloadsFromTemplates": 2,
            "acceptedCount": 1,
            "failingControls": [
                {
                    "requirement": "Privileged Containers",
                    "title": "Title of Privileged Containers",
                    "failingCount": 3,
                },
                {
                    "requirement": "HostPath Volumes",
                    "title": "Title of HostPath Volumes",
                    "failingCount": 1,
                },
            ],
        })
    );
    Ok(())
}

#[test]
fn the_workloads_read_by_the_framework_that_read_the_most() {
    assert_eq!(summary().workload_count, 12);
}

#[test]
fn a_framework_turned_off_for_the_cluster_has_no_score_and_fails_nothing() -> Result<(), String> {
    let summary = summary();
    let cis = summary.frameworks.get(2).ok_or("the third framework")?;
    assert_eq!(cis.framework, "CIS Kubernetes");
    assert!(cis.is_turned_off);
    assert_eq!(cis.score, None);
    assert!(cis.failing_controls.is_empty());
    Ok(())
}

#[test]
fn the_lowest_score_of_what_applies_is_what_the_page_sorts_by() -> Result<(), String> {
    let summary = summary();
    assert_eq!(
        get_lowest_kubernetes_compliance_score(Some(&summary.frameworks)),
        Some(20.0)
    );
    assert_eq!(get_lowest_kubernetes_compliance_score(None), None);
    let mut unscored = summary
        .frameworks
        .first()
        .cloned()
        .ok_or("the first framework")?;
    unscored.score = None;
    let mut turned_off = summary
        .frameworks
        .get(1)
        .cloned()
        .ok_or("the second framework")?;
    turned_off.is_turned_off = true;
    assert_eq!(
        get_lowest_kubernetes_compliance_score(Some(&[unscored, turned_off])),
        None
    );
    Ok(())
}

#[test]
fn it_is_small_a_clusters_findings_stay_on_its_own_page() {
    let written = to_json(&summary()).to_string();
    assert!(!written.contains("findings"));
    assert!(written.len() < 2000);
}

// --- a stored summary, read back ---

fn stored() -> Value {
    to_json(&summarize_kubernetes_compliance(
        &compliance(vec![framework(
            KubernetesComplianceFramework::PssBaseline,
            |_| {},
        )]),
        refreshed_at(),
    ))
}

#[test]
fn a_stored_summary_reads_as_it_was_written() {
    let stored = stored();
    assert_eq!(
        to_json(&read_kubernetes_compliance_summary(&stored)),
        stored
    );
}

#[test]
fn a_stored_summary_takes_a_framework_it_does_not_know_a_new_one_needs_no_change_here(
) -> Result<(), String> {
    let mut with_new = stored();
    with_new
        .get_mut("frameworks")
        .and_then(Value::as_array_mut)
        .ok_or("its frameworks")?
        .push(json!({
            "framework": "NSA/CISA Hardening",
            "fullName": "NSA/CISA Kubernetes Hardening Guide",
            "score": 64.4,
            "isTurnedOff": false,
            "failingControls": [{ "requirement": "Non-root containers", "failingCount": 2 }],
        }));
    let read = read_kubernetes_compliance_summary(&with_new).ok_or("the summary")?;
    assert_eq!(
        to_json(read.frameworks.get(1).ok_or("the new framework")?),
        json!({
            "framework": "NSA/CISA Hardening",
            "fullName": "NSA/CISA Kubernetes Hardening Guide",
            "score": 64,
            "isTurnedOff": false,
            "controlsEvaluated": 0,
            "controlsPassing": 0,
            "controlsNotEvaluated": 0,
            "workloadsEvaluated": 0,
            "workloadsPassing": 0,
            "workloadsFromTemplates": 0,
            "acceptedCount": 0,
            "failingControls": [{
                "requirement": "Non-root containers",
                "title": "Non-root containers",
                "failingCount": 2,
            }],
        })
    );
    Ok(())
}

#[test]
fn one_of_another_version_or_not_a_summary_at_all_reads_as_not_scored_yet() -> Result<(), String> {
    let stored = stored();
    let with = |key: &str, value: Value| -> Result<Value, String> {
        let mut changed = stored.clone();
        changed
            .as_object_mut()
            .ok_or("an object")?
            .insert(key.to_string(), value);
        Ok(changed)
    };
    assert_eq!(
        read_kubernetes_compliance_summary(&with(
            "version",
            json!(KUBERNETES_COMPLIANCE_SUMMARY_VERSION + 1)
        )?),
        None
    );
    assert_eq!(
        read_kubernetes_compliance_summary(&with("refreshedAt", json!("yesterday"))?),
        None
    );
    assert_eq!(read_kubernetes_compliance_summary(&Value::Null), None);
    assert_eq!(read_kubernetes_compliance_summary(&json!("text")), None);
    assert_eq!(read_kubernetes_compliance_summary(&json!([stored])), None);
    Ok(())
}

#[test]
fn a_field_of_the_wrong_type_is_read_as_none_and_a_broken_framework_left_out() -> Result<(), String>
{
    let mut broken = stored();
    {
        let frameworks = broken
            .get_mut("frameworks")
            .and_then(Value::as_array_mut)
            .ok_or("its frameworks")?;
        let first = frameworks
            .first_mut()
            .and_then(Value::as_object_mut)
            .ok_or("the first framework")?;
        first.insert("score".into(), json!("high"));
        first.insert("workloadsEvaluated".into(), json!(-3));
        first.insert(
            "failingControls".into(),
            json!([{ "title": "no id" }, "text"]),
        );
        frameworks.push(json!({ "score": 10 }));
    }
    broken
        .as_object_mut()
        .ok_or("an object")?
        .insert("podCount".into(), json!("many"));
    let read = read_kubernetes_compliance_summary(&broken).ok_or("the summary")?;
    assert_eq!(read.pod_count, 0);
    assert_eq!(read.frameworks.len(), 1);
    let first = read.frameworks.first().ok_or("the first framework")?;
    assert_eq!(first.score, None);
    assert_eq!(first.workloads_evaluated, 0);
    assert!(first.failing_controls.is_empty());
    Ok(())
}

// --- when a summary just worked out is due again, nothing changing (#12345) ---

fn acceptance(
    id: &str,
    expires_at: Option<DateTime<Utc>>,
    is_expired: bool,
) -> KubernetesComplianceAcceptanceEntry {
    KubernetesComplianceAcceptanceEntry {
        id: id.to_string(),
        framework: KubernetesComplianceFramework::PssBaseline,
        requirement: Some("Privileged Containers".to_string()),
        object: KubernetesComplianceObject {
            kind: "DaemonSet".to_string(),
            namespace: "kube-system".to_string(),
            name: id.to_string(),
        },
        note: "Programs the node's network.".to_string(),
        accepted_at: None,
        accepted_by: None,
        expires_at: expires_at.map(iso),
        is_expired,
        is_on_cluster: true,
    }
}

#[test]
fn by_its_max_age_of_six_hours_spread_over_its_last_hour_by_the_cluster_and_the_time() {
    assert_eq!(KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_MINUTES, 360);
    assert_eq!(KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_SPREAD_MINUTES, 60);
    let ages: Vec<f64> = (0..500)
        .map(|index| {
            let due_at = get_kubernetes_compliance_summary_next_due_at(
                &format!("cluster-{index}"),
                refreshed_at(),
                &compliance(Vec::new()),
            );
            minutes_until(refreshed_at(), due_at)
        })
        .collect();
    assert!(ages.iter().all(|age| (300.0..=360.0).contains(age)));
    // Spread over the hour, not piled on one minute of it.
    for ten_minutes in 0..6 {
        let low = 300.0 + f64::from(ten_minutes) * 10.0;
        let count = ages
            .iter()
            .filter(|age| **age >= low && **age < low + 10.0)
            .count();
        assert!(count > 40, "{low}: {count}");
    }
}

#[test]
fn the_same_for_the_same_cluster_scored_at_the_same_time_wherever_it_is_worked_out() {
    let cluster = "11111111-1111-4111-8111-111111111111";
    let first = get_kubernetes_compliance_summary_next_due_at(
        cluster,
        refreshed_at(),
        &compliance(Vec::new()),
    );
    assert_eq!(
        get_kubernetes_compliance_summary_next_due_at(
            cluster,
            refreshed_at(),
            &compliance(Vec::new())
        ),
        first
    );
    // Scored again later, it lands elsewhere in the spread.
    let later_refresh = minutes_after(refreshed_at(), 5);
    let later = get_kubernetes_compliance_summary_next_due_at(
        cluster,
        later_refresh,
        &compliance(Vec::new()),
    );
    assert_ne!(
        minutes_until(later_refresh, later),
        minutes_until(refreshed_at(), first)
    );
}

#[test]
fn when_a_finding_it_accepts_expires_first_the_finding_fails_again_from_then() {
    let expires_at = minutes_after(refreshed_at(), 90);
    let answer = compliance(vec![
        framework(KubernetesComplianceFramework::PssBaseline, |data| {
            data.acceptances = Some(vec![
                acceptance("forever", None, false),
                acceptance(
                    "in-three-hours",
                    Some(minutes_after(refreshed_at(), 180)),
                    false,
                ),
                acceptance("in-ninety-minutes", Some(expires_at), false),
            ]);
        }),
        framework(KubernetesComplianceFramework::CisKubernetes, |data| {
            data.acceptances = Some(vec![acceptance(
                "in-two-hours",
                Some(minutes_after(refreshed_at(), 120)),
                false,
            )]);
        }),
    ]);
    assert_eq!(
        get_kubernetes_compliance_summary_next_due_at("cluster-1", refreshed_at(), &answer),
        expires_at
    );
}

#[test]
fn an_acceptance_that_expired_already_one_that_expires_after_the_max_age_or_an_older_servers_answer_changes_nothing(
) {
    let by_max_age = get_kubernetes_compliance_summary_next_due_at(
        "cluster-1",
        refreshed_at(),
        &compliance(Vec::new()),
    );
    let answer = compliance(vec![
        framework(KubernetesComplianceFramework::PssBaseline, |data| {
            data.acceptances = Some(vec![
                acceptance("expired", Some(minutes_after(refreshed_at(), -5)), true),
                acceptance("expiring-now", Some(refreshed_at()), false),
                acceptance(
                    "next-week",
                    Some(minutes_after(refreshed_at(), 7 * 24 * 60)),
                    false,
                ),
            ]);
        }),
        // An older server's answer lists no acceptances.
        framework(KubernetesComplianceFramework::CisKubernetes, |_| {}),
    ]);
    assert_eq!(
        get_kubernetes_compliance_summary_next_due_at("cluster-1", refreshed_at(), &answer),
        by_max_age
    );
}

#[test]
fn an_inventory_change_is_scored_at_most_this_often_the_refresh_interval_stays_fifteen_minutes() {
    assert_eq!(KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES, 15);
}

// --- how fresh the page says a summary is ---

fn freshness(
    refreshed: Option<DateTime<Utc>>,
    due_at: Option<&str>,
    is_connected: bool,
    now: DateTime<Utc>,
) -> KubernetesComplianceSummaryFreshness {
    let refreshed = refreshed.map(iso);
    get_kubernetes_compliance_summary_freshness(refreshed.as_deref(), due_at, is_connected, now)
}

#[test]
fn not_scored_yet() {
    assert_eq!(
        freshness(None, None, true, refreshed_at()),
        KubernetesComplianceSummaryFreshness::Missing
    );
}

#[test]
fn fresh_while_its_agent_reports_and_the_job_keeps_up() {
    let due_at = iso(minutes_after(refreshed_at(), 15));
    assert_eq!(
        freshness(
            Some(refreshed_at()),
            Some(&due_at),
            true,
            minutes_after(
                refreshed_at(),
                15 + KUBERNETES_COMPLIANCE_SUMMARY_LATE_MINUTES
            )
        ),
        KubernetesComplianceSummaryFreshness::Fresh
    );
}

#[test]
fn fresh_however_old_while_nothing_it_reads_changed() {
    let due_at = iso(minutes_after(refreshed_at(), 340));
    assert_eq!(
        freshness(
            Some(refreshed_at()),
            Some(&due_at),
            true,
            minutes_after(refreshed_at(), 335)
        ),
        KubernetesComplianceSummaryFreshness::Fresh
    );
}

#[test]
fn late_once_it_has_been_due_for_twice_the_refresh_interval_its_agent_still_reporting() {
    assert_eq!(KUBERNETES_COMPLIANCE_SUMMARY_LATE_MINUTES, 30);
    // Its inventory changed ten minutes after it was scored.
    let due = minutes_after(refreshed_at(), 15);
    let due_at = iso(due);
    assert_eq!(
        freshness(
            Some(refreshed_at()),
            Some(&due_at),
            true,
            minutes_after(due, 30)
        ),
        KubernetesComplianceSummaryFreshness::Fresh
    );
    assert_eq!(
        freshness(
            Some(refreshed_at()),
            Some(&due_at),
            true,
            minutes_after(due, 31)
        ),
        KubernetesComplianceSummaryFreshness::Late
    );
}

#[test]
fn when_it_is_due_is_not_known_an_older_servers_record_late_past_its_max_age_and_the_margin() {
    for due_at in [None, Some("not a date")] {
        assert_eq!(
            freshness(
                Some(refreshed_at()),
                due_at,
                true,
                minutes_after(refreshed_at(), 360 + 30)
            ),
            KubernetesComplianceSummaryFreshness::Fresh,
            "{due_at:?}"
        );
        assert_eq!(
            freshness(
                Some(refreshed_at()),
                due_at,
                true,
                minutes_after(refreshed_at(), 360 + 31)
            ),
            KubernetesComplianceSummaryFreshness::Late,
            "{due_at:?}"
        );
    }
}

#[test]
fn from_the_agents_last_report_once_it_stopped_reporting_however_recently_scored_or_long_due() {
    assert_eq!(
        freshness(
            Some(refreshed_at()),
            None,
            false,
            minutes_after(refreshed_at(), 1)
        ),
        KubernetesComplianceSummaryFreshness::Disconnected
    );
    let due_at = iso(refreshed_at());
    assert_eq!(
        freshness(
            Some(refreshed_at()),
            Some(&due_at),
            false,
            minutes_after(refreshed_at(), 600)
        ),
        KubernetesComplianceSummaryFreshness::Disconnected
    );
}
