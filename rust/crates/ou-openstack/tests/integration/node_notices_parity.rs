//! Who a part's project notices tell, beside what Node's own code answered:
//! `tests/fixtures/node_notices.json.gz` was written by Node's `OpenStackBlastRadius.ts`,
//! `OpenStackProjectNotice.ts`, `OpenStackProjectNotices` (`describeDecision`, `factsFor`),
//! `OpenStackStatusPageService.ts`, `OpenStackMaintenancePart.ts` and `OpenStackAlertContext`
//! (`getOpenStackPartOfSeries` and what it reads of a monitor's steps), at `9d77202ce4e`, over
//! seeded random inputs: blast radii built and merged, notices on, off, previewed for another
//! address and for parts no project holds, a part's key and words, an event's parts as kept, and
//! series labels in each spelling.
use crate::common::{differences, fixture, text, TestResult};
use chrono::{DateTime, TimeZone, Utc};
use ou_openstack::alert_context::{
    is_monitor_of_disabled_workers, metric_names_of_monitor, part_of_series, project_of_series,
    SeriesPart,
};
use ou_openstack::blast_radius::{
    build_blast_radius, describe_blast_radius, describe_holdings, is_blast_radius_empty,
    merge_blast_radii, BlastRadius, CountByProject, COUNTS,
};
use ou_openstack::maintenance_part::read_maintenance_parts;
use ou_openstack::project_notice::{
    count_not_told, decide_notices, describe_decision, is_notice_armed, notice_facts,
    notice_part_key, notice_recipient, projects_to_decide_for, FactsOf, NoticeEvent, NoticePart,
    NoticeRecipient,
};
use ou_openstack::status_page_service::{describe_part_to_a_project, status_page_service_of_part};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const NODE: &[u8] = include_bytes!("../fixtures/node_notices.json.gz");

type Error = Box<dyn std::error::Error>;

fn section(node: &Value, name: &str) -> Result<Vec<Value>, Error> {
    let cases = node[name].as_array().cloned().unwrap_or_default();
    if cases.is_empty() {
        return Err(format!("the fixture has no {name}").into());
    }
    Ok(cases)
}

fn same(ours: &Value, node: &Value, what: &str, failures: &mut Vec<String>) {
    let mut found = Vec::new();
    differences(ours, node, "", &mut found);
    if !found.is_empty() {
        failures.push(format!("{what}: {}", found.join("; ")));
    }
}

fn names(value: &Value) -> HashMap<String, String> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, name)| name.as_str().map(|name| (key.clone(), name.to_string())))
        .collect()
}

fn counts_of(value: &Value) -> Vec<CountByProject> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let count = COUNTS
                .iter()
                .find(|(_, key, ..)| Some(*key) == entry["count"].as_str())?
                .0;
            let by_project = entry["byProject"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|one| {
                    (
                        text(&one["projectId"]),
                        one["count"].as_f64().unwrap_or(0.0),
                    )
                })
                .collect();
            Some((count, by_project))
        })
        .collect()
}

fn part(value: &Value) -> NoticePart<'_> {
    NoticePart {
        kind: value["kind"].as_str().unwrap_or(""),
        external_id: value["externalId"].as_str(),
        name: value["name"].as_str(),
        region_name: value["regionName"].as_str(),
    }
}

fn at(value: &Value) -> Result<Option<DateTime<Utc>>, Error> {
    match value.as_str() {
        Some(text) => Ok(Some(
            DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc),
        )),
        None => Ok(None),
    }
}

#[test]
fn radii_are_built_merged_and_described_as_node_did() -> TestResult {
    let node = fixture(NODE)?;
    let mut failures = Vec::new();
    for (index, case) in section(&node, "radii")?.iter().enumerate() {
        let input = &case["input"];
        let radius = build_blast_radius(
            &counts_of(&input["counts"]),
            &names(&input["projectNames"]),
            &names(&input["projectDomains"]),
            input["isKnown"].as_bool().unwrap_or(true),
            input["includeEveryProject"] == json!(true),
        );
        same(
            &serde_json::to_value(&radius)?,
            &case["output"],
            &format!("radius {index}"),
            &mut failures,
        );
        same(
            &json!(describe_blast_radius(&radius)),
            &case["words"],
            &format!("radius {index} words"),
            &mut failures,
        );
        same(
            &json!(describe_holdings(&radius.holdings)),
            &case["countWords"],
            &format!("radius {index} count words"),
            &mut failures,
        );
        same(
            &json!(is_blast_radius_empty(&radius)),
            &case["isEmpty"],
            &format!("radius {index} empty"),
            &mut failures,
        );
    }
    for (index, case) in section(&node, "merges")?.iter().enumerate() {
        let inputs: Vec<BlastRadius> = serde_json::from_value(case["inputs"].clone())?;
        same(
            &serde_json::to_value(merge_blast_radii(&inputs))?,
            &case["output"],
            &format!("merge {index}"),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[test]
fn each_part_tells_whom_node_told_and_says_what_node_said() -> TestResult {
    let node = fixture(NODE)?;
    let occurred_at = Utc
        .with_ymd_and_hms(2026, 12, 18, 12, 0, 0)
        .single()
        .ok_or("a time")?;
    let mut failures = Vec::new();
    let mut told = 0;
    for (index, case) in section(&node, "decisions")?.iter().enumerate() {
        let what = |name: &str| format!("decision {index} {name}");
        let radius: Option<BlastRadius> = serde_json::from_value(case["radius"].clone())?;
        let owner = case["ownerProjectId"].as_str();
        let notices: Vec<NoticeRecipient> = serde_json::from_value(case["notices"].clone())?;
        let existing: HashSet<String> = case["existing"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect();
        let decision = decide_notices(radius.as_ref(), owner, &notices, &existing);
        let output = &case["output"];
        told += decision.told.len();

        let told_of: Vec<Value> = decision
            .told
            .iter()
            .map(|one| json!({ "id": one.notice.id, "project": one.project }))
            .collect();
        let node_told: Vec<Value> = output["told"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|one| json!({ "id": one["notice"]["id"], "project": one["project"] }))
            .collect();
        same(
            &json!(told_of),
            &json!(node_told),
            &what("told"),
            &mut failures,
        );
        same(
            &serde_json::to_value(&decision.not_told)?,
            &output["notTold"],
            &what("not told"),
            &mut failures,
        );
        same(
            &serde_json::to_value(&decision.of_no_project)?,
            &output["ofNoProject"],
            &what("of no project"),
            &mut failures,
        );
        same(
            &json!(decision.is_reach_known),
            &output["isReachKnown"],
            &what("reach known"),
            &mut failures,
        );
        same(
            &serde_json::to_value(projects_to_decide_for(radius.as_ref(), owner))?,
            &case["toDecideFor"],
            &what("to decide for"),
            &mut failures,
        );
        let counts: Vec<Value> = count_not_told(&decision.not_told)
            .iter()
            .map(|(reason, count)| json!({ "reason": reason, "count": count }))
            .collect();
        same(
            &json!(counts),
            &case["notToldCounts"],
            &what("not told counts"),
            &mut failures,
        );
        let armed: Vec<bool> = notices.iter().map(is_notice_armed).collect();
        same(&json!(armed), &case["armed"], &what("armed"), &mut failures);
        let recipients: Vec<Option<String>> = notices.iter().map(notice_recipient).collect();
        same(
            &json!(recipients),
            &case["recipients"],
            &what("recipients"),
            &mut failures,
        );
        let line = describe_decision(&decision).map(|line| line.into_string());
        same(&json!(line), &case["line"], &what("line"), &mut failures);

        // What each told project's notice says, of the event and the times Node was asked about.
        let node_facts = case["facts"].as_array().cloned().unwrap_or_default();
        if node_facts.len() != decision.told.len() {
            failures.push(format!(
                "{}: {} where Node had {}",
                what("facts"),
                decision.told.len(),
                node_facts.len()
            ));
            continue;
        }
        for (one, facts) in decision.told.iter().zip(&node_facts) {
            let event = if facts["event"] == json!("Maintenance Planned") {
                NoticeEvent::MaintenancePlanned
            } else {
                NoticeEvent::IncidentOpened
            };
            let ours = notice_facts(
                one,
                &FactsOf {
                    event,
                    part: part(&case["part"]),
                    zone_name: facts["zoneName"].as_str(),
                    occurred_at,
                    starts_at: at(&facts["startsAt"])?,
                    ends_at: at(&facts["endsAt"])?,
                },
            );
            same(
                &serde_json::to_value(&ours)?,
                facts,
                &what("facts"),
                &mut failures,
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(told > 50, "only {told} told");
    Ok(())
}

#[test]
fn parts_are_keyed_named_and_read_as_node_read_them() -> TestResult {
    let node = fixture(NODE)?;
    let mut failures = Vec::new();
    for (index, case) in section(&node, "partKeys")?.iter().enumerate() {
        same(
            &json!(notice_part_key(&part(&case["part"]))),
            &case["output"],
            &format!("part key {index}"),
            &mut failures,
        );
    }
    for (index, case) in section(&node, "words")?.iter().enumerate() {
        let of = part(&case["part"]);
        same(
            &json!(status_page_service_of_part(&of)),
            &case["service"],
            &format!("service {index}"),
            &mut failures,
        );
        same(
            &json!(describe_part_to_a_project(&of)),
            &case["words"],
            &format!("words {index}"),
            &mut failures,
        );
    }
    for (index, case) in section(&node, "maintenance")?.iter().enumerate() {
        same(
            &serde_json::to_value(read_maintenance_parts(Some(&case["value"])))?,
            &case["output"],
            &format!("maintenance {index}"),
            &mut failures,
        );
    }
    for (index, case) in section(&node, "series")?.iter().enumerate() {
        let labels = case["labels"].as_object();
        let steps = Some(&case["steps"]).filter(|steps| !steps.is_null());
        let names = metric_names_of_monitor(steps);
        same(
            &json!(names),
            &case["metricNames"],
            &format!("series {index} metric names"),
            &mut failures,
        );
        // Node takes a worker of these three services for the hypervisor of its host.
        let of_services_node_leaves_out = |part: &SeriesPart| {
            let service = part.external_id.split('/').nth(1);
            part.kind == "Service" && matches!(service, Some("baremetal" | "sharev2" | "dns"))
        };
        let mut parts = part_of_series(labels, &names);
        parts.retain(|part| !of_services_node_leaves_out(part));
        same(
            &serde_json::to_value(parts)?,
            &case["parts"],
            &format!("series {index} parts"),
            &mut failures,
        );
        same(
            &json!(is_monitor_of_disabled_workers(steps)),
            &case["disabledWorkers"],
            &format!("series {index} disabled"),
            &mut failures,
        );
        same(
            &json!(project_of_series(labels)),
            &case["project"],
            &format!("series {index} project"),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
