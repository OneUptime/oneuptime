//! The closing report beside Node's own: `fixtures/node_closing_reports.json` holds what
//! `buildSecurityCaseClosingReport` of Node's server at `9d77202ce4e` was given and wrote.

use super::*;
use crate::security_case_ai_look::action_log::ActionRow;
use crate::security_case_ai_look::limits::{ActionReason, StoredWord};
use crate::security_case_ai_look::planner::LogRow;
use crate::security_case_step_checks::response_plan::{
    ResponseStepCheck, ResponseStepCompletion, ResponseText,
};
use crate::security_case_step_checks::types::{
    evidence_of, plain_sentence, EvidenceBuilder, SentenceTemplate,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use uuid::Uuid;

type Tested = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("fixtures/node_closing_reports.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Written {
    name: String,
    case_number: String,
    title: String,
    verdict: String,
    first_detected_at: Option<DateTime<Utc>>,
    last_detected_at: Option<DateTime<Utc>>,
    detection_count: i32,
    opening_rule_name: Option<String>,
    entities: Vec<SecurityEntity>,
    mitre_tactics: Vec<String>,
    has_incident: bool,
    /// Each a key, a phase, its words, and what is known of it.
    steps: Vec<(String, ResponsePhase, String, Known)>,
    actions: Vec<Action>,
    blocks: Vec<Block>,
    ai_name: String,
    report: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Known {
    values: BTreeMap<String, String>,
    rule_text: Option<String>,
    is_done: bool,
    is_checked_by_one_uptime: bool,
    done_by_name: Option<String>,
    check: Option<(CheckState, String, BTreeMap<String, String>)>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Action {
    kind: String,
    status: String,
    step_key: Option<String>,
    target: Option<String>,
    done_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Block {
    value: String,
    expires_at: Option<DateTime<Utc>>,
}

fn step((key, phase, words, known): &(String, ResponsePhase, String, Known)) -> ResponseStep {
    ResponseStep {
        key: key.clone(),
        phase: *phase,
        text: ResponseText {
            template: SentenceTemplate::Single(words.clone()),
            values: known.values.clone(),
            ..ResponseText::plain("")
        },
        ai_text: None,
        rule_text: known.rule_text.clone(),
        detail: None,
        is_detail_warning: false,
        quotes: Vec::new(),
        is_outside_oneuptime: false,
        copy_value: None,
        unvouched_forwarding: None,
        action: None,
        completion: ResponseStepCompletion::ByTask,
        is_done: known.is_done,
        task_id: None,
        done_by_name: known.done_by_name.clone(),
        done_at: None,
        check: known
            .check
            .as_ref()
            .map(|(state, words, values)| ResponseStepCheck {
                step_key: key.clone(),
                state: *state,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: plain_sentence(
                        SentenceTemplate::Single(words.clone()),
                        values.clone(),
                    ),
                    facts: Vec::new(),
                    links: Vec::new(),
                    docs_path: None,
                    data: BTreeMap::new(),
                }),
                checked_at: None,
                state_since: None,
            }),
        is_checked_by_oneuptime: known.is_checked_by_one_uptime,
    }
}

fn row(action: &Action) -> Option<ActionRow> {
    Some(ActionRow {
        id: Uuid::nil(),
        log: LogRow {
            kind: ActionKind::parse(&action.kind)?,
            status: ActionStatus::parse(&action.status)?,
            reason: ActionReason::OnItsOwn,
            mode: None,
            step_key: action.step_key.clone(),
            created_at: DateTime::<Utc>::MIN_UTC,
            done_at: action.done_at,
        },
        target: action.target.clone(),
        run_id: None,
        report: None,
        evidence: None,
        asked_at: None,
        changed_at: DateTime::<Utc>::MIN_UTC,
    })
}

#[test]
fn a_report_reads_as_nodes_does() -> Tested {
    let cases: Vec<Written> = serde_json::from_str(NODE)?;
    assert_eq!(cases.len(), 3);
    for case in &cases {
        let plan = ResponsePlan {
            steps: case.steps.iter().map(step).collect(),
            done: 0,
            total: 0,
            checked: 0,
            is_ready_to_mark_contained: false,
            is_containment_verified: false,
            regressed_step_keys: Vec::new(),
        };
        let log: Vec<ActionRow> = case.actions.iter().filter_map(row).collect();
        assert_eq!(log.len(), case.actions.len(), "{}", case.name);
        let blocks: Vec<(String, Option<DateTime<Utc>>)> = case
            .blocks
            .iter()
            .map(|block| (block.value.clone(), block.expires_at))
            .collect();
        let report = write(&ReportFacts {
            number: &case.case_number,
            title: &case.title,
            verdict: &case.verdict,
            first_detected_at: case.first_detected_at,
            last_detected_at: case.last_detected_at,
            detection_count: case.detection_count,
            opened_by: case.opening_rule_name.as_deref(),
            entities: &case.entities,
            mitre_tactics: &case.mitre_tactics,
            has_incident: case.has_incident,
            plan: &plan,
            log: &log,
            blocks: &blocks,
            ai_name: &case.ai_name,
        });
        assert_eq!(report, case.report, "{}", case.name);
    }
    Ok(())
}
