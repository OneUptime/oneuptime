//! The cases of Node's `IncidentFollowUpCheck.test.ts` about what is told and said.

use super::words::{WhyAgain, CHECKED_AGAIN};
use crate::investigation_context::linked_infrastructure::every_resource_of;
use crate::investigation_report::{
    analysis_of, build_branded_report, with_lead, InfrastructureCalls,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::PgRow;
use serde_json::{json, Value};
use uuid::Uuid;

fn at(minutes: i64) -> DateTime<Utc> {
    DateTime::UNIX_EPOCH + Duration::days(20_000) + Duration::minutes(minutes)
}

/// Alert #12, which opened two minutes after the incident on `resources`: what a record lists
/// each under, and its name.
fn opened_on(resources: &[(&str, &str)]) -> WhyAgain {
    let project = Uuid::from_u128(7);
    let row: PgRow = resources
        .iter()
        .map(|(relation, name)| {
            let resource = json!([{
                "_id": Uuid::from_u128(1), "name": name, "projectId": project,
                "cloudResourceKind": "environment",
            }]);
            ((*relation).to_string(), resource)
        })
        .collect();
    WhyAgain {
        incident_created_at: at(0),
        alert_number: Some(12),
        alert_number_with_prefix: None,
        title: "High CPU on web-2".to_string(),
        opened_at: at(2),
        severity: None,
        root_cause: None,
        on: every_resource_of(&row, project),
        analyzed_at: None,
    }
}

fn message(again: &WhyAgain) -> String {
    let activity = again.activity();
    let message = activity.get("message").and_then(Value::as_str);
    message.unwrap_or_default().to_string()
}

#[test]
fn the_model_reads_why_first() {
    let mut again = opened_on(&[("hosts", "web-1")]);
    again.title = "[Host] High CPU Utilization (>80%) - web-1".to_string();
    again.severity = Some("Warning".to_string());
    again.root_cause = Some("CPU busy (user + system) was 97.4%.".to_string());
    again.analyzed_at = Some(at(1));
    assert_eq!(
        again.context(),
        "# Why you are checking again\nOneUptime AI already investigated this incident (its analysis finished 2024-10-04T00:01:00.000Z and is in the internal notes below). Since then, alert #12 \"[Host] High CPU Utilization (>80%) - web-1\" opened on Host \"web-1\" at 2024-10-04T00:02:00.000Z, 2 minutes after this incident. Its severity is Warning. Root cause recorded on the alert: CPU busy (user + system) was 97.4%.\nCheck whether this alert explains the incident: read the alert and the resource's telemetry around it (for a Docker or Podman host, its containers too), then write your report as usual. Begin the Summary by saying whether this alert changes the earlier analysis, and how.\n"
    );
    // What is not known is left out.
    let plain = opened_on(&[]).context();
    assert!(
        plain.contains("already investigated this incident. Since then, alert #12 \"High CPU on web-2\" opened at 2024-10-04T00:02:00.000Z, 2 minutes after this incident.\nCheck whether"),
        "{plain}"
    );
}

#[test]
fn the_report_opens_with_why_and_its_analysis_stays_the_same() {
    let mut again = opened_on(&[("hosts", "web-1")]);
    again.title = "[Host] High CPU Utilization (>80%) - web-1".to_string();
    let lead = again.report_lead();
    assert!(lead.as_str().starts_with(CHECKED_AGAIN));
    for analysis in [
        "**Summary** The host's CPU alert confirms it.\n\n**Checked again** after the restart, it stayed at 4%.",
        "I looked at web-1 and found nothing new.",
    ] {
        let report = build_branded_report(analysis, None, &[], 2, InfrastructureCalls::default(), None);
        let posted = with_lead(&report, &lead);
        let start = "## 🧠 AI — Automated Root Cause Analysis\n\n**Checked again** after alert #12 opened on host web-1, 2 minutes after this incident was declared: \\[Host\\] High CPU Utilization (>80%) - web-1.\n\n";
        assert!(posted.starts_with(&format!("{start}{analysis}")), "{posted}");
        assert_eq!(analysis_of(&posted), analysis);
        assert_eq!(analysis_of(&report), analysis);
    }
    // Words of the model's that only start the same are its own.
    let long = format!("**Checked again** {}", "word ".repeat(300).trim_end());
    let report = build_branded_report(&long, None, &[], 2, InfrastructureCalls::default(), None);
    assert_eq!(analysis_of(&report), long);
}

#[test]
fn the_activity_names_the_alert_and_where_it_opened() {
    let mut again = opened_on(&[("hosts", "web-1")]);
    assert_eq!(
        again.activity(),
        json!({
            "message": "Checking again: alert #12 opened on host web-1 after the first analysis",
            "severity": "Info",
            "followUpCheck": {
                "alertNumber": 12, "resourceKind": "Host", "resourceName": "web-1",
                "minutesAfterIncident": 2,
            },
        })
    );
    again.alert_number_with_prefix = Some("ALT-12".to_string());
    assert_eq!(
        again.activity()["followUpCheck"]["alertNumberWithPrefix"],
        json!("ALT-12")
    );
}

/// What people read names a resource in the middle of a sentence; the model reads its label.
#[test]
fn a_resource_is_named_as_its_reader_needs_it() {
    for (relation, name, in_sentence, label) in [
        ("dockerHosts", "web-2", "Docker host", "Docker host"),
        (
            "networkDevices",
            "core-1",
            "network device",
            "Network device",
        ),
        ("databaseServers", "orders", "database", "Database"),
        (
            "cloudResources",
            "checkout",
            "cloud environment",
            "Cloud environment",
        ),
    ] {
        let again = opened_on(&[(relation, name)]);
        assert_eq!(
            again.report_lead().as_str(),
            format!("**Checked again** after alert #12 opened on {in_sentence} {name}, 2 minutes after this incident was declared: High CPU on web-2.")
        );
        assert_eq!(
            message(&again),
            format!(
                "Checking again: alert #12 opened on {in_sentence} {name} after the first analysis"
            )
        );
        let context = again.context();
        assert!(
            context.contains(&format!("opened on {label} \"{name}\" at")),
            "{context}"
        );
    }
    // One without a name is its kind.
    let unnamed = opened_on(&[("hosts", "")]);
    assert!(message(&unnamed).contains(" opened on host after "));
    assert!(unnamed
        .report_lead()
        .as_str()
        .contains(" opened on host, 2 minutes after"));
    let nowhere = opened_on(&[]);
    assert_eq!(
        message(&nowhere),
        "Checking again: alert #12 opened on this incident's infrastructure after the first analysis"
    );
    assert_eq!(
        nowhere.report_lead().as_str(),
        "**Checked again** after alert #12 opened on infrastructure linked to this incident, 2 minutes after this incident was declared: High CPU on web-2."
    );
}

#[test]
fn an_alert_on_several_resources_is_named_with_the_first() {
    let again = opened_on(&[("kubernetesClusters", "prod-eu"), ("hosts", "web-1")]);
    let lead = again.report_lead().into_string();
    assert!(
        lead.contains("opened on host web-1, 2 minutes after"),
        "{lead}"
    );
    assert!(message(&again).contains("opened on host web-1 after"));
    let context = again.context();
    assert!(
        context.contains("opened on Host \"web-1\", Kubernetes cluster \"prod-eu\" at"),
        "{context}"
    );
}

#[test]
fn a_name_stays_words_in_the_report() {
    let again = opened_on(&[("dockerSwarmClusters", "swarm_*prod* [eu]")]);
    let lead = again.report_lead().into_string();
    assert!(
        lead.contains("\\*prod\\*") && lead.contains("\\[eu\\]"),
        "{lead}"
    );
    // The activity is plain text.
    assert!(message(&again).contains("Docker Swarm cluster swarm_*prod* [eu] after"));
}

#[test]
fn the_alert_is_numbered_as_the_dashboard_does() {
    let mut again = opened_on(&[("hosts", "web-1")]);
    again.alert_number_with_prefix = Some("ALT-12".to_string());
    let lead = again.report_lead().into_string();
    assert!(
        lead.starts_with("**Checked again** after alert ALT-12 opened on host web-1, "),
        "{lead}"
    );
    again.alert_number_with_prefix = None;
    again.alert_number = None;
    assert_eq!(
        message(&again),
        "Checking again: an alert opened on host web-1 after the first analysis"
    );
}

#[test]
fn the_title_ends_the_sentence() {
    let mut again = opened_on(&[("hosts", "web-1")]);
    let mut ending = |title: &str, minutes: i64| {
        again.title = title.to_string();
        again.opened_at = at(minutes);
        let lead = again.report_lead().into_string();
        lead.split_once("host web-1, ")
            .map(|(_, end)| end.to_string())
            .unwrap_or_default()
    };
    assert_eq!(
        ending("  The disk is full. . ", 1),
        "1 minute after this incident was declared: The disk is full."
    );
    assert_eq!(
        ending(" ", 0),
        "within a minute of this incident being declared."
    );
    let long = ending(&"a".repeat(300), 2);
    let end = format!(": {}….", "a".repeat(199));
    assert!(long.ends_with(&end), "{long}");
}
