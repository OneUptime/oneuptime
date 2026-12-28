//! Node's `ProductionReviewReadableIncidents.test.ts` and the reader half of
//! `ProductionReviewSensitiveData.test.ts` at `9d77202ce4e`: a stored review, as its reader may
//! read it.

use std::collections::HashSet;

use serde_json::{json, Value};

use super::*;
use crate::production_review::report::ProductionReviewPointJson;
use crate::production_review::test_fixtures::{full_report, NAMED_INCIDENT_ID, OPEN_INCIDENT_ID};

fn report_json(change: &dyn Fn(&mut ProductionReviewReport)) -> Value {
    let mut report = full_report();
    change(&mut report);
    serde_json::to_value(report).unwrap_or_default()
}

fn ids(report: &Value) -> Vec<String> {
    items_of(report)
        .iter()
        .map(|incident| id_text(incident.get("incidentId")))
        .collect()
}

fn hiding(hidden: &'static [&'static str]) -> impl Fn(&str) -> bool {
    move |incident_id: &str| !hidden.contains(&incident_id)
}

fn kept(report: &Value, hidden: &'static [&'static str]) -> (Value, bool) {
    let mut kept = report.clone();
    let changed = keep_readable_incidents(&mut kept, &hiding(hidden));
    (kept, changed)
}

#[test]
fn a_review_whose_every_incident_the_reader_may_read_is_the_same_review() {
    let report = report_json(&|_| {});
    assert_eq!(kept(&report, &[]), (report, false));
}

#[test]
fn an_incident_the_reader_may_not_read_leaves_the_list_and_the_counts() {
    let report = report_json(&|_| {});
    let (kept, changed) = kept(&report, &[OPEN_INCIDENT_ID]);
    assert!(changed);
    assert_eq!(ids(&kept), vec![NAMED_INCIDENT_ID.to_string()]);
    // In all, and open: the hidden one was open.
    assert_eq!(
        kept["incidents"]["total"],
        json!(report["incidents"]["total"].as_u64().unwrap_or(0) - 1)
    );
    assert_eq!(
        kept["incidents"]["open"],
        json!(report["incidents"]["open"].as_u64().unwrap_or(0) - 1)
    );
    let text = kept.to_string();
    assert!(!text.contains("INC-45"));
    assert!(!text.contains(OPEN_INCIDENT_ID));
    // What else it says stays.
    assert_eq!(kept["exceptions"], report["exceptions"]);
    assert_eq!(kept["pullRequest"], report["pullRequest"]);
}

#[test]
fn a_closed_one_leaves_the_open_count_as_it_was_and_takes_the_code_it_named() {
    let report = report_json(&|_| {});
    let (kept, _) = kept(&report, &[NAMED_INCIDENT_ID]);
    assert_eq!(kept["incidents"]["open"], report["incidents"]["open"]);
    assert_eq!(
        kept["incidents"]["total"],
        json!(report["incidents"]["total"].as_u64().unwrap_or(0) - 1)
    );
    assert!(!kept["incidents"].to_string().contains("charge.ts"));
}

#[test]
fn counts_never_go_below_nothing_and_ids_are_read_whatever_their_case() {
    let report = report_json(&|report| {
        report.incidents.total = 1;
        report.incidents.open = 0;
    });
    let (none, _) = kept(&report, &[OPEN_INCIDENT_ID, NAMED_INCIDENT_ID]);
    assert_eq!(
        none["incidents"],
        json!({"total": 0, "open": 0, "items": []})
    );
    let upper = report_json(&|report| {
        report.incidents.items[0].incident_id = OPEN_INCIDENT_ID.to_uppercase();
    });
    assert_eq!(
        ids(&kept(&upper, &[OPEN_INCIDENT_ID]).0),
        vec![NAMED_INCIDENT_ID.to_string()]
    );
}

fn with_points(points: Vec<ProductionReviewPointJson>) -> Value {
    report_json(&|report| report.points = points.clone())
}

fn point(text: &str, incident_ids: Option<Vec<String>>) -> ProductionReviewPointJson {
    ProductionReviewPointJson {
        text: text.to_string(),
        incident_ids,
    }
}

fn texts(report: &Value) -> Vec<String> {
    report["points"]
        .as_array()
        .map(|points| {
            points
                .iter()
                .map(|point| point["text"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_point_resting_on_a_hidden_incident_goes_and_one_resting_on_none_or_on_one_the_reader_reads_stays(
) {
    let report = with_points(vec![
        point(
            "An open incident names the line this edits.",
            Some(vec![OPEN_INCIDENT_ID.to_string()]),
        ),
        point(
            "A past root cause names the file this edits.",
            Some(vec![NAMED_INCIDENT_ID.to_string()]),
        ),
        point(
            "Both incidents name this code.",
            Some(vec![
                NAMED_INCIDENT_ID.to_string(),
                OPEN_INCIDENT_ID.to_uppercase(),
            ]),
        ),
        point("`chargeCard` throws often here.", Some(Vec::new())),
    ]);
    assert_eq!(
        texts(&kept(&report, &[OPEN_INCIDENT_ID]).0),
        vec![
            "A past root cause names the file this edits.".to_string(),
            "`chargeCard` throws often here.".to_string(),
        ]
    );
}

#[test]
fn a_point_kept_before_what_it_rests_on_was_recorded_goes_when_it_names_a_hidden_incidents_label() {
    let report = with_points(vec![
        point("INC-45 is open, and this edits the line it names.", None),
        point("As in (inc-45), the card can be null.", None),
        // Another label that starts the same is another incident.
        point("INC-450 was a different outage entirely.", None),
        point("INC-31's root cause names `charge.ts`.", None),
        point("`chargeCard` throws often here.", None),
    ]);
    assert_eq!(
        texts(&kept(&report, &[OPEN_INCIDENT_ID]).0),
        vec![
            "INC-450 was a different outage entirely.".to_string(),
            "INC-31's root cause names `charge.ts`.".to_string(),
            "`chargeCard` throws often here.".to_string(),
        ]
    );
    // A letter of any script next to it makes it another word; a letter beyond the BMP is read
    // a code unit at a time, as charAt reads it, and is no word character.
    let scripts = with_points(vec![
        point("éINC-45 is another word.", None),
        point("INC-45𝐀 counts as the label.", None),
    ]);
    assert_eq!(
        texts(&kept(&scripts, &[OPEN_INCIDENT_ID]).0),
        vec!["éINC-45 is another word.".to_string()]
    );
}

#[test]
fn a_label_with_no_number_names_no_one_incident_such_a_point_stays() {
    let report = report_json(&|report| {
        report.points = vec![point(
            "An Incident on this service names the code this edits.",
            None,
        )];
        report.incidents.items[0].label = "Incident".to_string();
    });
    assert_eq!(texts(&kept(&report, &[OPEN_INCIDENT_ID]).0).len(), 1);
}

#[test]
fn each_incident_a_review_lists_once_in_lower_case_and_none_for_no_review() {
    let report = report_json(&|report| {
        let mut again = report.incidents.items[0].clone();
        again.incident_id = OPEN_INCIDENT_ID.to_uppercase();
        report.incidents.items.push(again);
    });
    assert_eq!(
        incident_ids(Some(&report)),
        vec![OPEN_INCIDENT_ID.to_string(), NAMED_INCIDENT_ID.to_string()]
    );
    assert!(incident_ids(None).is_empty());
    let mut without = report;
    if let Some(report) = without.as_object_mut() {
        report.remove("incidents");
    }
    assert!(incident_ids(Some(&without)).is_empty());
}

fn section_with(points: Value) -> Value {
    json!({"points": points, "moreCount": 0, "droppedCount": 0, "isFailOn": true, "isAiRead": false})
}

#[test]
fn a_reader_who_may_not_read_data_security_reads_every_point_without_what_production_knows() {
    let bucket = json!({
        "key": "bucket-key",
        "kind": "Infrastructure",
        "checkId": "public-read",
        "path": "infra/s3.tf",
        "line": 3,
        // The diff's own sensitivity; a known store of Restricted data gave it its severity.
        "sensitivity": "Internal",
        "severity": "Critical",
        "production": {"store": {"dataStoreId": "store-1", "name": "acme-card-exports-prod",
                                  "sensitivity": "Restricted", "dataTypeNames": ["Card number"]}},
    });
    let column = json!({
        "key": "column-key",
        "kind": "Migration",
        "checkId": "new-personal-data-column",
        "sensitivity": "Restricted",
        "severity": "High",
        "production": {"store": {"dataStoreId": "store-2", "name": "orders-db", "sensitivity": "Public",
                                  "dataTypeNames": []},
                       "table": {"name": "public.customers", "dataTypeNames": [], "sameData": [], "otherStoreCount": 0}},
    });
    let log = json!({
        "key": "email-key",
        "kind": "Telemetry",
        "checkId": "sensitive-data-in-telemetry",
        "sensitivity": "Confidential",
        "severity": "High",
        "production": {"maskedAtIngestBy": "Mask checkout emails"},
    });
    let mut section = section_with(json!([bucket, column, log]));
    assert!(without_production(&mut section));
    let text = section.to_string();
    for known in [
        "acme-card-exports-prod",
        "orders-db",
        "public.customers",
        "Mask checkout emails",
    ] {
        assert!(!text.contains(known), "{known}");
    }
    let points = section["points"].as_array().cloned().unwrap_or_default();
    assert!(points.iter().all(|point| point.get("production").is_none()));
    // The bucket's severity is its own sensitivity's; a migration's store says nothing of how bad
    // its point is, and a telemetry point had no store.
    assert_eq!(
        points
            .iter()
            .map(|point| point["severity"].clone())
            .collect::<Vec<_>>(),
        vec![json!("High"), json!("High"), json!("High")]
    );
    // Nothing to hold back: the same section.
    let mut plain = section_with(json!([{"key": "k", "kind": "Telemetry", "severity": "Low"}]));
    let before = plain.clone();
    assert!(!without_production(&mut plain));
    assert_eq!(plain, before);
}

#[test]
fn an_outcome_is_kept_whole_when_nothing_is_hidden_and_its_sentence_is_written_again_otherwise() {
    let report = report_json(&|report| {
        report.exceptions.clear();
        report.operations.clear();
        report.hot_functions.clear();
        report.suspect_deploys.clear();
    });
    let mut outcome = json!({"summary": "As stored", "productionReview": report});
    let every: HashSet<String> = [OPEN_INCIDENT_ID, NAMED_INCIDENT_ID]
        .iter()
        .map(|id| id.to_string())
        .collect();
    let before = outcome.clone();
    keep_outcome(&mut outcome, &every, "pull request", true);
    assert_eq!(outcome, before);
    keep_outcome(&mut outcome, &HashSet::new(), "merge request", true);
    assert_eq!(outcome["productionReview"]["incidents"]["items"], json!([]));
    assert_eq!(
        outcome["summary"],
        json!("Nothing in production runs through this merge request's changes.")
    );
    // No review: nothing to keep.
    let mut bare = json!({"summary": "Fixed it"});
    keep_outcome(&mut bare, &HashSet::new(), "pull request", false);
    assert_eq!(bare, json!({"summary": "Fixed it"}));
}

#[test]
fn the_hosts_word_for_what_a_review_task_reviews() {
    assert_eq!(term(None), "pull request");
    let gitlab = json!({"codeHostPullRequest": {
        "codeRepositoryId": "3ae4c1a8-7a8b-4c4e-9a52-1d2d5e0f6a11",
        "provider": "GitLab",
        "pullRequestNumber": 12,
    }});
    assert_eq!(term(Some(&gitlab)), "merge request");
}
