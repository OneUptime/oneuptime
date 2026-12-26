//! A triage's first message beside Node's own.
//!
//! `fixtures/node_triage_context.json` holds what `SecurityCaseAIContextBuilder.buildContext` of
//! Node's server at `9d77202ce4e` was given - the facts of a case each - and what it answered: the
//! message, what was left out of it, and whether its scan found text written to steer an AI.

use super::context::describe;
use super::facts::{CaseFacts, LinkedHost, OfferedPlaybook, RiskOfEntity, TeamNote};
use super::scan::SteeringTextScan;
use crate::security_data_hooks::common::date_of;
use crate::security_protected_entities::ProtectedEntityRule;
use crate::security_signals::entities::SecurityEntity;
use ou_ai::prompt_text::PromptOmissions;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;

type Tested = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("fixtures/node_triage_context.json");

/// One case Node was asked for, and its answer.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
    name: String,
    /// The facts, as Node's `SecurityCaseTriageData`.
    triage: Value,
    context: Vec<String>,
    omissions: PromptOmissions,
    is_steering: bool,
}

fn read<T: DeserializeOwned>(value: &Value, key: &str) -> serde_json::Result<T> {
    serde_json::from_value(value[key].clone())
}

/// Every element of the list `value` holds under `key`, as `read_one` reads it.
fn each<T>(
    value: &Value,
    key: &str,
    read_one: impl Fn(&Value) -> serde_json::Result<T>,
) -> serde_json::Result<Vec<T>> {
    let listed: Vec<Value> = read(value, key)?;
    listed.iter().map(read_one).collect()
}

/// Node's facts of a case, as the triage's own.
fn facts_of(triage: &Value) -> serde_json::Result<CaseFacts> {
    Ok(CaseFacts {
        case: read(triage, "securityCase")?,
        detections: read(triage, "detections")?,
        detection_total: read(triage, "detectionTotal")?,
        linked_hosts: each(triage, "linkedHosts", |host| {
            Ok(LinkedHost {
                id: read(host, "id")?,
                name: read(host, "name")?,
                matched_by: read(host, "matchedBy")?,
                certainty: read(host, "certainty")?,
                reason: read(host, "reason")?,
                os_type: read(host, "osType")?,
                last_seen_at: date_of(&host["lastSeenAt"]),
                owner_teams: read(host, "ownerTeams")?,
                owner_users: read(host, "ownerUsers")?,
            })
        })?,
        connections: read(triage, "connections")?,
        telemetry_mentions: read(triage, "telemetryMentions")?,
        incident: read(triage, "incident")?,
        protected_entities: each(triage, "protectedEntities", |rule| {
            Ok(ProtectedEntityRule {
                entity_type: read(rule, "type")?,
                value: read(rule, "value")?,
            })
        })?,
        playbooks: each(triage, "playbooks", |playbook| {
            Ok(OfferedPlaybook {
                id: read(playbook, "id")?,
                name: read(playbook, "name")?,
                description: read(playbook, "description")?,
                trigger: read(playbook, "trigger")?,
                steps: read(playbook, "steps")?,
            })
        })?,
        notes: each(triage, "notes", |note| {
            Ok(TeamNote {
                author: read(note, "author")?,
                note: read(note, "note")?,
                posted_at: date_of(&note["postedAt"]),
            })
        })?,
        entity_risks: each(triage, "entityRisks", |risk| {
            Ok(RiskOfEntity {
                entity: SecurityEntity {
                    entity_type: read(risk, "type")?,
                    value: read(risk, "value")?,
                },
                score: read(risk, "score")?,
                threshold: read(risk, "threshold")?,
                criticality: read(risk, "criticality")?,
                sources: read(risk, "sources")?,
            })
        })?,
    })
}

/// Node writes the names of an incident's state and severity as they are. They are the project's
/// own words like every other name, so here they are quoted like every other.
fn with_quoted_incident_words(line: &str) -> String {
    line.replace(
        "state Investigating, severity Critical",
        r#"state "Investigating", severity "Critical""#,
    )
}

#[test]
fn a_case_is_described_as_node_describes_it() -> Tested {
    let cases: Vec<Asked> = serde_json::from_str(NODE)?;
    assert!(cases.len() > 30);
    for asked in cases {
        let scan = SteeringTextScan::default();
        let facts = facts_of(&asked.triage).map_err(|error| format!("{}: {error}", asked.name))?;
        let (context, omissions) = describe(&facts, &scan);
        let expected: Vec<String> = asked
            .context
            .iter()
            .map(|line| with_quoted_incident_words(line))
            .collect();
        for (at, (said, expected)) in context.split('\n').zip(&expected).enumerate() {
            assert_eq!(said, expected, "line {at} of: {}", asked.name);
        }
        assert_eq!(
            context.split('\n').count(),
            expected.len(),
            "{}",
            asked.name
        );
        assert_eq!(omissions, asked.omissions, "{}", asked.name);
        assert_eq!(scan.is_found(), asked.is_steering, "{}", asked.name);
    }
    Ok(())
}
