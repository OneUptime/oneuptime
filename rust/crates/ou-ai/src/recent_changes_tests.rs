use chrono::Utc;
use serde_json::{json, Map, Value};

use super::{
    describe_change_event_fields, describe_change_event_source, describe_impact, first_value,
    short_commit_sha, ChangeFields, NotChecked, RecentChange,
};
use crate::change_impact::{ChangeImpact, ChangeImpactVerdict};

#[test]
fn recent_changes_formatting_sources_fields_fill_from_and_impact_cover_all_branches() {
    // first_value with string, number, bool/null
    let mut attrs = Map::new();
    attrs.insert("n".to_string(), json!(42));
    attrs.insert("blank".to_string(), json!("   "));
    attrs.insert("b".to_string(), Value::Bool(true));
    assert_eq!(
        first_value(&attrs, &["blank", "b", "n"]),
        Some("42".to_string())
    );

    // short_commit_sha
    assert_eq!(short_commit_sha("0123456789abcdef"), "0123456");
    assert_eq!(short_commit_sha("short"), "short");

    // All describe_change_event_source variants
    for (src, expected_sub) in [
        ("api", "change-events API"),
        ("service-version", "service.version"),
        ("kubernetes", "ReplicaSet"),
        ("app-platform", "app platform"),
        ("oneuptime-ai", "OneUptime AI"),
        ("runbook", "runbook"),
        ("cloud", "activity log"),
        ("cloud-health", "health events"),
        ("openstack", "OpenStack"),
        ("github", "GitHub webhook"),
        ("custom-src", "custom-src"),
    ] {
        assert!(describe_change_event_source(src).contains(expected_sub));
    }

    // ChangeFields::fill_from + describe_change_event_fields with every single branch
    let mut full = ChangeFields::default();
    let other = ChangeFields {
        source: Some("cloud".to_string()),
        version: Some("2.0".to_string()),
        previous_version: Some("1.9".to_string()),
        environment: Some("prod".to_string()),
        commit_sha: Some("abcdef1234567890".to_string()),
        branch: Some("main".to_string()),
        pull_request: Some("#42".to_string()),
        status: Some("succeeded".to_string()),
        kubernetes_cluster_id: Some("c1".to_string()),
        kubernetes_cluster_name: Some("prod-eks".to_string()),
        kubernetes_namespace: Some("payments".to_string()),
        kubernetes_deployment: Some("checkout".to_string()),
        kubernetes_replica_set: Some("rs-2".to_string()),
        previous_replica_set: Some("rs-1".to_string()),
        command: Some("kubectl apply".to_string()),
        cloud_account_id: Some("123456789012".to_string()),
        cloud_region: Some("us-east-1".to_string()),
        cloud_resource_id: Some("i-abc".to_string()),
        cloud_operation: Some("UpdateService".to_string()),
        cloud_actor: Some("deploy-bot".to_string()),
        app_platform_app: Some("web".to_string()),
        app_platform_revision: Some("rev-2".to_string()),
        previous_revision: Some("rev-1".to_string()),
        repository_url: Some("https://github.com/acme/web".to_string()),
        incident_id: Some("incident-1".to_string()),
        alert_id: Some("alert-1".to_string()),
        resource_id: Some("host-1".to_string()),
    };
    full.fill_from(&other);
    assert_eq!(full, other);
    let line = describe_change_event_fields(&full);
    assert!(line.contains("1.9 \u{2192} 2.0"));
    assert!(line.contains("deployment payments/checkout"));
    assert!(line.contains("app web"));
    assert!(line.contains("revision rev-1 \u{2192} rev-2"));
    assert!(line.contains("ReplicaSet rs-1 \u{2192} rs-2"));
    assert!(line.contains("commit abcdef1"));
    assert!(line.contains("PR #42"));
    assert!(line.contains("branch main"));
    assert!(line.contains("command: kubectl apply"));
    assert!(line.contains("UpdateService by deploy-bot"));
    assert!(line.contains("on i-abc"));
    assert!(line.contains("account 123456789012, us-east-1"));
    assert!(line.contains("activity log"));

    // Single-sided branches (no previous_version / no previous_revision / no previous_replica_set / no cloud_actor / no cloud_region)
    let partial = ChangeFields {
        version: Some("3.0".to_string()),
        app_platform_revision: Some("rev-9".to_string()),
        kubernetes_replica_set: Some("rs-9".to_string()),
        cloud_operation: Some("Reboot".to_string()),
        cloud_account_id: Some("acct-1".to_string()),
        ..ChangeFields::default()
    };
    let line2 = describe_change_event_fields(&partial);
    assert!(line2.contains("version 3.0"));
    assert!(line2.contains("revision rev-9"));
    assert!(line2.contains("ReplicaSet rs-9"));
    assert!(line2.contains("Reboot"));
    assert!(line2.contains("account acct-1"));

    // describe_impact & NotChecked::describe across all variants
    let mk_change =
        |source: Option<&str>, impact: Option<ChangeImpact>, nc: Option<NotChecked>| RecentChange {
            id: "1".to_string(),
            ids: vec!["1".to_string()],
            time: Utc::now(),
            event_type: "Deploy".to_string(),
            titles: vec!["Deploy".to_string()],
            service_id: None,
            fields: ChangeFields {
                source: source.map(str::to_string),
                ..ChangeFields::default()
            },
            impact,
            not_checked: nc,
        };
    for nc in [
        NotChecked::NoService,
        NotChecked::TooMany,
        NotChecked::Unread,
        NotChecked::TookTooLong,
    ] {
        assert!(describe_impact(&mk_change(None, None, Some(nc))).starts_with("Not checked:"));
    }
    assert!(describe_impact(&mk_change(None, None, None)).starts_with("Not checked:"));

    let suspect = |src: Option<&str>| {
        let _ = src;
        ChangeImpact {
            verdict: ChangeImpactVerdict::Suspect,
            reasons: vec!["error rate jumped".to_string()],
            before: None,
            after: None,
            new_exception_types: Vec::new(),
        }
    };
    assert!(describe_impact(&mk_change(
        Some("openstack"),
        Some(suspect(Some("openstack"))),
        None
    ))
    .starts_with("Suspect because"));
    assert!(
        describe_impact(&mk_change(Some("github"), Some(suspect(None)), None))
            .contains("minutes after it:")
    );
    assert!(describe_impact(&mk_change(
        None,
        Some(ChangeImpact {
            verdict: ChangeImpactVerdict::NoStep,
            reasons: Vec::new(),
            before: None,
            after: None,
            new_exception_types: Vec::new(),
        }),
        None
    ))
    .contains("did not jump"));
    assert!(describe_impact(&mk_change(
        None,
        Some(ChangeImpact {
            verdict: ChangeImpactVerdict::Unknown,
            reasons: Vec::new(),
            before: None,
            after: None,
            new_exception_types: Vec::new(),
        }),
        None
    ))
    .contains("Too little telemetry"));
}
