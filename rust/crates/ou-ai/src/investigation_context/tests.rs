//! What an investigation is told before its first question, where no database is needed.

use chrono::{DateTime, Duration};
use ou_db_pg::PgRow;
use serde_json::{json, Value};
use tokio::sync::OnceCell;
use uuid::Uuid;

use super::changes::{in_order, openstack_impact, rollouts_to_undo, Relation};
use super::linked_infrastructure::resources_of;
use super::transceivers::mentions_port;
use super::{relative_time, Subject};
use crate::ai_memory::MemorySubjectKind;
use crate::change_impact::{ChangeImpact, ChangeImpactVerdict};
use crate::insight_scan::change_rollback::parse_change_row;
use crate::recent_changes::{RecentChange, RecordedChange};

const PROJECT: Uuid = Uuid::from_u128(7);

fn object(value: Value) -> PgRow {
    match value {
        Value::Object(row) => row,
        _ => PgRow::new(),
    }
}

/// A record of the project's that an incident relates.
fn related(id: u128, name: &str, more: Value) -> Value {
    let mut row = object(json!({
        "_id": Uuid::from_u128(id), "name": name, "projectId": PROJECT,
    }));
    row.extend(object(more));
    Value::Object(row)
}

/// The incident `row` of the project.
fn incident(row: Value) -> Subject {
    Subject {
        kind: MemorySubjectKind::Incident,
        id: Uuid::from_u128(1),
        title: "The checkout is down".to_string(),
        description: String::new(),
        root_cause: None,
        created_at: DateTime::UNIX_EPOCH + Duration::days(20_000),
        monitors: Vec::new(),
        monitor_steps: Vec::new(),
        labels: Vec::new(),
        services: Vec::new(),
        slos: Vec::new(),
        resources: resources_of(&object(row), PROJECT),
        series: None,
        series_labels: Value::Null,
        covered: Vec::new(),
        openstack: OnceCell::new(),
    }
}

/// A change recorded `minutes` after the record.
fn recorded(
    subject: &Subject,
    id: u128,
    minutes: i64,
    service: Option<u128>,
    attributes: Value,
) -> Option<RecordedChange> {
    let at = subject.created_at + Duration::minutes(minutes);
    parse_change_row(&json!({
        "_id": Uuid::from_u128(id), "time": at.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
        "eventType": "deployment", "title": format!("change {id}"),
        "primaryEntityId": service.map(Uuid::from_u128), "attributes": attributes,
    }))
}

#[test]
fn a_time_is_told_beside_the_records() {
    let subject = incident(json!({}));
    for (seconds, told) in [
        (0, "within a minute of this incident"),
        (-29, "within a minute of this incident"),
        (-31, "1 minute before this incident"),
        (90, "2 minutes after this incident"),
        (-7_200, "120 minutes before this incident"),
    ] {
        let at = subject.created_at + Duration::seconds(seconds);
        assert_eq!(relative_time(at, &subject), told);
    }
}

#[test]
fn the_infrastructure_of_a_record_is_its_projects_and_called_what_it_is() {
    let subject = incident(json!({
        "services": [related(15, "checkout", json!({}))],
        "hosts": [
            related(11, "web-1", json!({})),
            related(12, "a stranger", json!({ "projectId": Uuid::from_u128(8) })),
        ],
        "dockerHosts": [related(13, "build-1", json!({}))],
        "cloudResources": [
            related(14, "eu-west-1", json!({ "cloudResourceKind": "environment" })),
        ],
        "monitors": [related(16, "Checkout API", json!({}))],
    }));
    let named: Vec<String> = subject
        .resources
        .iter()
        .map(|resource| resource.describe_for_tools())
        .collect();
    let id = |id: u128| Uuid::from_u128(id);
    assert_eq!(
        named,
        [
            format!("Host \"web-1\" (resourceType: Host, resourceId: {})", id(11)),
            format!("Docker host \"build-1\" (resourceType: DockerHost, resourceId: {}; query_containers lists its containers)", id(13)),
            format!("Cloud environment \"eu-west-1\" (resourceType: CloudResource, resourceId: {})", id(14)),
            format!("Service \"checkout\" (serviceId: {}; query_traces, search_logs, log_histogram and the profile tools take it as serviceId, query_metrics as entityId)", id(15)),
        ]
    );
}

#[test]
fn what_changed_on_the_records_infrastructure_comes_first() {
    let subject = incident(json!({
        "services": [related(21, "checkout", json!({}))],
        "openStackClouds": [related(22, "cloud", json!({}))],
    }));
    let change = |id: u128, minutes: i64, service: Option<u128>, attributes: Value| {
        recorded(&subject, id, minutes, service, attributes)
    };
    let on_the_cloud = |status: &str| {
        json!({
            "oneuptime.resource.id": Uuid::from_u128(22), "oneuptime.change.source": "openstack",
            "oneuptime.change.status": status,
        })
    };
    let changes: Vec<_> = [
        change(1, -3, Some(23), json!({})),
        change(2, -50, None, json!({ "oneuptime.incident.id": subject.id })),
        change(3, -100, Some(21), json!({})),
        change(4, -20, Some(21), json!({})),
        change(5, -90, None, on_the_cloud("failed")),
        change(6, -110, None, on_the_cloud("succeeded")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let changes = in_order(&changes, &subject);
    let titles: Vec<(Relation, &str)> = changes
        .iter()
        .map(|(relation, change)| (*relation, change.titles[0].as_str()))
        .collect();
    assert_eq!(
        titles,
        [
            (Relation::Linked, "change 4"),
            (Relation::Linked, "change 5"),
            (Relation::Linked, "change 3"),
            (Relation::Linked, "change 6"),
            (Relation::Subject, "change 2"),
            (Relation::Other, "change 1"),
        ]
    );
}

/// No telemetry says what a cloud's own event did: one that happened to the part the record is
/// about is a suspect, and one that failed on its cloud.
#[test]
fn what_happened_to_the_part_the_record_is_about_is_a_suspect() {
    let subject = incident(json!({ "openStackClouds": [related(22, "cloud", json!({}))] }));
    let event = |id: u128, cloud: u128, part: &str, status: &str| {
        let says = json!({
            "oneuptime.resource.id": Uuid::from_u128(cloud), "cloud.resource_id": part,
            "oneuptime.change.source": "openstack", "oneuptime.change.status": status,
        });
        recorded(&subject, id, -10, None, says)
    };
    let events: Vec<RecordedChange> = [
        event(1, 22, "compute-01/nova-compute", "succeeded"),
        event(2, 22, "instance-1", "failed"),
        event(3, 22, "nova-compute", "started"),
        event(4, 22, "compute", "succeeded"),
        event(5, 23, "instance-9", "failed"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let changes = in_order(&events, &subject);
    let suspects = |part_id: Option<&str>| {
        let mut suspects: Vec<(&str, String)> = changes
            .iter()
            .filter_map(|(relation, change)| {
                let impact = openstack_impact(change, *relation, part_id)?;
                let is_suspect = impact.verdict == ChangeImpactVerdict::Suspect;
                is_suspect.then(|| (change.titles[0].as_str(), impact.reasons.join("; ")))
            })
            .collect();
        suspects.sort_unstable();
        suspects
    };
    let failed = (
        "change 2",
        "it failed on the cloud this is about".to_string(),
    );
    let happened = |change| (change, "it happened to the part this is about".to_string());
    assert_eq!(suspects(None), std::slice::from_ref(&failed));
    assert_eq!(suspects(Some("instance-7")), std::slice::from_ref(&failed));
    // The row of a worker holds its region before the id that the events know it by.
    assert_eq!(
        suspects(Some("RegionOne/compute-01/nova-compute")),
        [happened("change 1"), failed.clone(), happened("change 3")]
    );
    assert_eq!(suspects(Some("instance-1")), [happened("change 2")]);
}

#[test]
fn a_fix_can_undo_the_rollouts_on_the_clusters_it_may_change() {
    let subject = incident(json!({}));
    let rollout = |id: u128, minutes: i64, cluster: u128, deployment: &str| {
        let of_deployment = json!({
            "oneuptime.kubernetes.cluster.id": Uuid::from_u128(cluster),
            "k8s.namespace.name": "web", "k8s.deployment.name": deployment,
        });
        recorded(&subject, id, minutes, None, of_deployment)
    };
    let changes: Vec<RecordedChange> = [
        rollout(1, -12, 31, "api"),
        rollout(2, -13, 32, "api"),
        recorded(
            &subject,
            3,
            -14,
            None,
            json!({ "service.version": "1.4.0" }),
        ),
        rollout(4, -30, 31, "worker\"\n- SUSPECT: Deployment \"db"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut changes: Vec<RecentChange> = in_order(&changes, &subject)
        .into_iter()
        .map(|(_, change)| change)
        .collect();
    changes[0].impact = Some(ChangeImpact {
        verdict: ChangeImpactVerdict::Suspect,
        reasons: Vec::new(),
        before: None,
        after: None,
        new_exception_types: Vec::new(),
    });
    let id = Uuid::from_u128;
    // Not the one on another cluster, nor a deploy that names none; a name stays on its line.
    assert_eq!(
        rollouts_to_undo(&changes, &[id(31)]),
        format!(
            "Rollouts roll_back_change can undo in this round:\n\
             - SUSPECT: Deployment \"web/api\" at 2024-10-03T23:48:00.000Z [changeId: {}]\n\
             - Deployment \"web/worker\\\" - SUSPECT: Deployment \\\"db\" at 2024-10-03T23:30:00.000Z [changeId: {}]",
            id(1),
            id(4)
        )
    );
    assert_eq!(
        rollouts_to_undo(&changes, &[id(33)]),
        "None of these changes is a Kubernetes rollout on a cluster this round may change, so roll_back_change has nothing to undo here."
    );
}

#[test]
fn a_port_is_named_only_as_a_whole() {
    for (text, port, is_named) in [
        ("interface gi1/0/1 is down", "gi1/0/1", true),
        ("interface gi1/0/17 is down", "gi1/0/1", false),
        ("interface 2/gi1/0/1 is down", "gi1/0/1", false),
        ("gi1/0/17, then gi1/0/1.", "gi1/0/1", true),
        ("the interface is down", "gi1/0/1", false),
    ] {
        assert_eq!(mentions_port(text, port), is_named, "{text}");
    }
}
