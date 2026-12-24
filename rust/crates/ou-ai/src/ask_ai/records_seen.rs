//! What Ask AI has seen of the workflows and files of code it changes, kept with the answers'
//! citations (Node's `AIChatRecordSeen.ts`). What a workflow's parts are is
//! [`crate::workflow_draft::seen`], and a file's version [`crate::code_changes::seen`].

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ask_ai::actions::is_action;

/// Record kind tracked in `AIChatCitation.recordSeen` and `pausedState.recordsSeenBeforeTurn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RecordSeenType {
    Workflow,
    CodeFile,
}

/// One part (workflow step/connection or code file version) as seen by the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordPartSeen {
    pub id: String,
    pub fingerprint: Option<String>,
}

/// Inclusive 1-indexed line range read from a code file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineRange {
    pub first: usize,
    pub last: usize,
}

/// Which lines of a code file were shown to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinesShown {
    pub line_count: usize,
    pub ranges: Vec<LineRange>,
}

/// One record snapshot seen by Ask AI in a tool result (`AIChatRecordSeen`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordSeen {
    pub record_type: RecordSeenType,
    pub record_id: String,
    pub revision: i64,
    pub parts: Vec<RecordPartSeen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_partial: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_shown: Option<LinesShown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_earlier_answer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_left_out_result: Option<bool>,
}

impl RecordSeen {
    /// Whether the model still has the text it was kept from in front of it
    /// (`isAIChatRecordInHand`): not one of an earlier answer, nor one left out of this one.
    pub(crate) fn is_in_hand(&self) -> bool {
        self.from_earlier_answer != Some(true) && self.from_left_out_result != Some(true)
    }

    /// Which record it is of: a file's branch and path are told apart by case.
    fn key(&self) -> (RecordSeenType, String) {
        let id = match self.record_type {
            RecordSeenType::Workflow => self.record_id.trim().to_lowercase(),
            RecordSeenType::CodeFile => self.record_id.clone(),
        };
        (self.record_type, id)
    }

    /// Whether both show the same version of a record: the same parts, in whichever order
    /// (`showsTheSame`).
    fn is_same_version(&self, other: &Self) -> bool {
        self.parts.len() == other.parts.len()
            && self.parts.iter().all(|part| other.parts.contains(part))
    }
}

/// Marks records from earlier conversation turns (`markAIChatRecordsFromEarlierAnswers`).
pub fn mark_from_earlier_answers(records: &[RecordSeen]) -> Vec<RecordSeen> {
    records
        .iter()
        .cloned()
        .map(|mut rec| {
            rec.from_earlier_answer = Some(true);
            rec
        })
        .collect()
}

/// Extracts all `RecordSeen` entries from saved `AIConversationMessage.citations`.
pub fn extract_records_seen_from_citations(citations: &[Value]) -> Vec<RecordSeen> {
    let mut out = Vec::new();
    for citation in citations {
        let Some(seen_val) = citation.get("recordSeen") else {
            continue;
        };
        if let Some(arr) = seen_val.as_array() {
            for item in arr {
                if let Ok(rec) = serde_json::from_value::<RecordSeen>(item.clone()) {
                    out.push(rec);
                }
            }
        } else if let Ok(rec) = serde_json::from_value::<RecordSeen>(seen_val.clone()) {
            out.push(rec);
        }
    }
    out
}

/// The records a turn's `citations` kept (`getRecordsSeen`), those marked whose results the
/// conversation has `left_out`: a long answer leaves out its oldest results, and the model no
/// longer has their text. What an action of Ask AI wrote stays in hand: its call holds it.
pub(crate) fn records_seen_in_turn(
    citations: &[Value],
    left_out: &HashSet<String>,
) -> Vec<RecordSeen> {
    let mut seen = Vec::new();
    for citation in citations {
        let text = |key: &str| {
            citation
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        let is_left_out = left_out.contains(text("id")) && !is_action(text("toolName"));
        for mut record in extract_records_seen_from_citations(std::slice::from_ref(citation)) {
            if is_left_out {
                record.from_left_out_result = Some(true);
            }
            seen.push(record);
        }
    }
    seen
}

/// Of `records`, those that say what the model knows of each record now, in their order
/// (`getLatestAIChatRecordsSeen`): from the last one that showed the whole of it on. Before that
/// one, those of the same version stay too while it shows only some lines, or its text is no
/// longer in hand: what was read of one version adds up. Of a record that was never shown whole
/// nothing is kept: a change the model saved itself says nothing of the rest.
pub fn latest_records_seen(records: Vec<RecordSeen>) -> Vec<RecordSeen> {
    let mut kept_from: HashMap<(RecordSeenType, String), usize> = HashMap::new();
    for (index, record) in records.iter().enumerate() {
        if record.is_partial != Some(true) {
            kept_from.insert(record.key(), index);
        }
    }
    for (key, from) in &mut kept_from {
        let last = *from;
        for (index, before) in records[..last].iter().enumerate().rev() {
            if records[*from].lines_shown.is_none() && records[*from].is_in_hand() {
                break;
            }
            if before.key() != *key {
                continue;
            }
            if before.is_partial == Some(true) || !before.is_same_version(&records[last]) {
                break;
            }
            *from = index;
        }
    }
    records
        .into_iter()
        .enumerate()
        .filter(|(index, record)| {
            kept_from
                .get(&record.key())
                .is_some_and(|from| index >= from)
        })
        .map(|(_, record)| record)
        .collect()
}

/// What the model knows of a workflow (`getAIChatRecordKnown`), each step and connection by its
/// fingerprint: as the last result that showed the whole of it, with the changes it saved itself
/// since laid over that. None when it never saw the workflow's steps.
pub(crate) fn workflow_known(
    records: &[RecordSeen],
    workflow_id: &str,
) -> Option<HashMap<String, String>> {
    let mut known: Option<HashMap<String, String>> = None;
    for record in records.iter().filter(|record| {
        record.record_type == RecordSeenType::Workflow
            && record.record_id.eq_ignore_ascii_case(workflow_id)
    }) {
        if record.is_partial != Some(true) {
            known = Some(HashMap::new());
        }
        let Some(parts) = known.as_mut() else {
            continue;
        };
        for part in &record.parts {
            match &part.fingerprint {
                Some(fingerprint) => parts.insert(part.id.clone(), fingerprint.clone()),
                None => parts.remove(&part.id),
            };
        }
    }
    known
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::code_changes::seen::{find_unseen, see_file, FileNow, Unseen};

    /// What a result showed of a workflow: the whole of it, or a change the model saved.
    fn workflow_record(is_partial: bool, parts: &[(&str, Option<&str>)]) -> RecordSeen {
        RecordSeen {
            record_type: RecordSeenType::Workflow,
            record_id: "workflow-a".to_string(),
            revision: 1,
            parts: parts
                .iter()
                .map(|(id, fingerprint)| RecordPartSeen {
                    id: (*id).to_string(),
                    fingerprint: fingerprint.map(str::to_string),
                })
                .collect(),
            is_partial: is_partial.then_some(true),
            lines_shown: None,
            from_earlier_answer: None,
            from_left_out_result: None,
        }
    }

    #[test]
    fn a_workflow_is_known_by_its_last_whole_read_and_what_the_chat_saved_since() {
        let read = workflow_record(false, &[("start", Some("a")), ("notify", Some("b"))]);
        let saved = workflow_record(true, &[("notify", Some("c")), ("start", None)]);
        let known_after =
            |records: Vec<RecordSeen>| workflow_known(&latest_records_seen(records), "WORKFLOW-A");

        assert_eq!(known_after(Vec::new()), None);
        // The steps it wrote itself say nothing of the ones it never saw.
        assert_eq!(known_after(vec![saved.clone()]), None);
        assert_eq!(
            known_after(vec![read.clone(), saved.clone()]),
            Some(HashMap::from([("notify".to_string(), "c".to_string())]))
        );
        // A later read is all it knows.
        assert_eq!(
            known_after(vec![saved.clone(), read.clone(), saved, read]),
            Some(HashMap::from([
                ("start".to_string(), "a".to_string()),
                ("notify".to_string(), "b".to_string()),
            ]))
        );
        let another = RecordSeen {
            record_id: "workflow-b".to_string(),
            ..workflow_record(false, &[])
        };
        assert_eq!(known_after(vec![another]), None);
    }

    /// What a read of `src/a.ts` on main showed: the version, and which of its 100 lines.
    fn window(version: &str, first: usize, last: usize) -> Option<RecordSeen> {
        see_file(
            Uuid::from_u128(3),
            "main",
            "src/a.ts",
            Some(version.to_string()),
            Some(LinesShown {
                line_count: 100,
                ranges: vec![LineRange { first, last }],
            }),
        )
    }

    /// What a change of `src/a.ts` would undo when main has `version` of it.
    fn unseen(records: Vec<RecordSeen>, version: &str) -> Option<Unseen> {
        find_unseen(
            &latest_records_seen(records),
            Uuid::from_u128(3),
            "main",
            "src/a.ts",
            &FileNow::File(version.to_string()),
        )
    }

    #[test]
    fn the_windows_of_one_version_add_up_and_another_version_starts_anew() {
        let records = |of: &[Option<RecordSeen>]| -> Vec<RecordSeen> {
            of.iter().flatten().cloned().collect()
        };
        let (first, rest) = (window("v1", 1, 50), window("v1", 51, 100));
        let both = records(&[first.clone(), rest.clone()]);
        assert_eq!(both.len(), 2);
        assert_eq!(latest_records_seen(both.clone()), both);
        assert_eq!(unseen(both.clone(), "v1"), None);
        assert_eq!(unseen(both.clone(), "v2"), Some(Unseen::ChangedSinceRead));

        // One window of a new version leaves out both of the old.
        let changed = records(&[first.clone(), rest, window("v2", 1, 50)]);
        assert_eq!(latest_records_seen(changed.clone()), changed[2..].to_vec());
        assert_eq!(
            unseen(changed, "v2"),
            Some(Unseen::ReadInPart {
                line_count: 100,
                lines_not_read: vec![LineRange {
                    first: 51,
                    last: 100
                }],
                lines_no_longer_in_hand: Vec::new(),
            })
        );
        // Read in an earlier answer, its text is no longer in hand.
        assert_eq!(
            unseen(mark_from_earlier_answers(&both), "v1"),
            Some(Unseen::ReadInEarlierAnswer)
        );
    }

    /// A long answer leaves out its oldest results. The model no longer has the text of a file it
    /// read there, but it has what it wrote itself: its call holds that.
    #[test]
    fn a_read_whose_result_was_left_out_is_no_longer_in_hand() {
        let citation = |id: &str, tool: &str, seen: Option<RecordSeen>| json!({ "id": id, "toolName": tool, "recordSeen": seen });
        let asked = |citations: &[Value], left_out: &[&str]| {
            let left_out: HashSet<String> = left_out.iter().map(|id| (*id).to_string()).collect();
            unseen(records_seen_in_turn(citations, &left_out), "v1")
        };
        let first = citation("C1", "read_code_file", window("v1", 1, 50));
        let rest = citation("C2", "read_code_file", window("v1", 51, 100));
        let read = [first.clone(), rest.clone()];
        assert_eq!(asked(&read, &[]), None);
        assert_eq!(asked(&read, &["C7"]), None);
        // Of a file read in two windows, the one left has only its part.
        assert_eq!(
            asked(&read, &["C1"]),
            Some(Unseen::PartNoLongerInHand {
                line_count: 100,
                lines_no_longer_in_hand: vec![LineRange { first: 1, last: 50 }],
            })
        );
        assert_eq!(
            asked(&read, &["C1", "C2"]),
            Some(Unseen::ReadEarlierInThisAnswer)
        );
        // Read again, it is in hand.
        let again = [
            first,
            rest,
            citation("C3", "read_code_file", window("v1", 1, 100)),
        ];
        assert_eq!(asked(&again, &["C1", "C2"]), None);

        let wrote = [citation(
            "C1",
            "commit_code_to_branch",
            window("v1", 1, 100),
        )];
        assert_eq!(asked(&wrote, &["C1"]), None);
    }

    #[test]
    fn a_citation_holds_one_record_or_several_and_a_damaged_one_is_left_out() {
        let seen = window("v1", 1, 50);
        let citations = vec![
            json!({ "id": "C1", "recordSeen": seen }),
            json!({ "id": "C2", "recordSeen": [seen, { "recordType": "CodeFile" }] }),
            json!({ "id": "C3" }),
        ];
        assert_eq!(extract_records_seen_from_citations(&citations).len(), 2);
    }
}
