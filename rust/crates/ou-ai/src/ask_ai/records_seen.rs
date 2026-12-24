//! Tracks what Ask AI has seen of workflows and repository files across turns
//! (`AIChatRecordSeen.ts`, `WorkflowDraft.ts`, `WorkflowDraftSeen.ts`, `CodeFileSeen.ts`,
//! `A4-T8-07`), and preserves existing workflow secrets, omitted arguments, and canvas positions
//! when updating a workflow draft.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use ou_db_pg::find_table;
use ou_workflow::builder::WorkflowDraft;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::setup_actions::SetupActionContext;

/// Internal argument key stamped by OneUptime when preparing an `update_workflow` call
/// (`WORKFLOW_DRAFT_PROPOSED_ON_KEY`).
pub const WORKFLOW_DRAFT_PROPOSED_ON_KEY: &str = "_workflowDraftProposedOn";

/// Placeholder emitted for secret/password workflow arguments (`HIDDEN_SECRET_VALUE`).
pub const HIDDEN_SECRET_VALUE: &str = "[hidden]";

/// Prefix of redacted values emitted by `ToolResultSerializer` (`REDACTED_VALUE_MARK`).
const REDACTED_VALUE_MARK: &str = "[redacted";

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

/// SHA-256 hex digest helper (first 32 hex chars).
fn short_digest(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Canonical JSON serialization with sorted object keys for deterministic fingerprinting.
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (idx, k) in keys.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                if let Ok(k_str) = serde_json::to_string(k) {
                    out.push_str(&k_str);
                }
                out.push(':');
                out.push_str(&canonical_json(&map[*k]));
            }
            out.push('}');
            out
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        other => other.to_string(),
    }
}

/// Whether a setting value still reads as hidden or redacted rather than a real new value
/// (`WorkflowDraft.ts::isReadBackHidden`).
pub fn is_read_back_hidden(value: &Value) -> bool {
    if value.as_str() == Some(HIDDEN_SECRET_VALUE) {
        return true;
    }
    let text = match value {
        Value::String(s) => s.as_str().to_string(),
        other => other.to_string(),
    };
    text.contains(REDACTED_VALUE_MARK)
}

/// Preserves existing workflow node IDs, internal IDs, canvas positions, omitted step arguments,
/// and `[hidden]` / `[redacted...]` secret argument values when replacing a workflow graph with
/// a newly built draft graph (`WorkflowDraft.ts::buildGraphFromDraft` with `existingGraph`).
pub fn merge_graph_with_existing(
    mut new_graph: Value,
    draft: &WorkflowDraft,
    existing_graph: Option<&Value>,
) -> Value {
    let Some(existing_graph) = existing_graph else {
        return strip_hidden_arguments_without_existing(new_graph);
    };

    let existing_nodes = existing_graph
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let existing_edges = existing_graph
        .get("edges")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut existing_by_step_id: HashMap<String, &Value> = HashMap::new();
    for node in &existing_nodes {
        let Some(data) = node.get("data").and_then(Value::as_object) else {
            continue;
        };
        if data.get("nodeType").and_then(Value::as_str) == Some("PlaceholderNode") {
            continue;
        }
        if let Some(step_id) = data.get("id").and_then(Value::as_str) {
            if !step_id.is_empty() {
                existing_by_step_id.insert(step_id.to_string(), node);
            }
        }
    }

    let draft_steps_by_id: HashMap<&str, &ou_workflow::builder::WorkflowDraftStep> = draft
        .steps
        .iter()
        .map(|step| (step.id.as_str(), step))
        .collect();

    // Map newly generated node IDs to preserved existing node IDs so edges stay connected.
    let mut node_id_remap: HashMap<String, String> = HashMap::new();

    if let Some(nodes) = new_graph.get_mut("nodes").and_then(Value::as_array_mut) {
        for node in nodes.iter_mut() {
            let Some(node_obj) = node.as_object_mut() else {
                continue;
            };
            let new_node_id = node_obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let (step_id, metadata_id) = match node_obj.get("data").and_then(Value::as_object) {
                Some(data) => (
                    data.get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    data.get("metadataId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                ),
                None => continue,
            };

            let matched_existing = existing_by_step_id.get(&step_id).copied().filter(|ex| {
                ex.pointer("/data/metadataId").and_then(Value::as_str) == Some(metadata_id.as_str())
            });
            let draft_step = draft_steps_by_id.get(step_id.as_str()).copied();

            if let Some(existing) = matched_existing {
                // 1. Preserve canvas position.
                if let Some(pos) = existing.get("position").cloned() {
                    node_obj.insert("position".to_string(), pos);
                }
                // 2. Preserve existing node ID + internalId.
                if let Some(existing_node_id) = existing.get("id").and_then(Value::as_str) {
                    if !new_node_id.is_empty() && existing_node_id != new_node_id {
                        node_id_remap.insert(new_node_id, existing_node_id.to_string());
                        node_obj.insert(
                            "id".to_string(),
                            Value::String(existing_node_id.to_string()),
                        );
                    }
                }
                let saved_args = existing
                    .pointer("/data/arguments")
                    .and_then(Value::as_object);
                let existing_internal_id = existing
                    .pointer("/data/internalId")
                    .and_then(Value::as_str)
                    .map(str::to_string);

                if let Some(data_obj) = node_obj.get_mut("data").and_then(Value::as_object_mut) {
                    if let Some(internal_id) = existing_internal_id {
                        data_obj.insert("internalId".to_string(), Value::String(internal_id));
                    }
                    // 3. Preserve omitted arguments or restore `[hidden]` / `[redacted...]` values
                    // (which `ou_workflow::builder::build_graph_from_draft` strips out).
                    let merged_args = match draft_step.and_then(|s| s.arguments.as_ref()) {
                        None => saved_args.cloned().unwrap_or_default(),
                        Some(draft_args) => {
                            let mut out = data_obj
                                .get("arguments")
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            for (arg_id, raw_val) in draft_args {
                                if is_read_back_hidden(raw_val) {
                                    if let Some(saved_val) =
                                        saved_args.and_then(|saved| saved.get(arg_id))
                                    {
                                        out.insert(arg_id.clone(), saved_val.clone());
                                    } else {
                                        out.remove(arg_id);
                                    }
                                }
                            }
                            out
                        }
                    };
                    data_obj.insert("arguments".to_string(), Value::Object(merged_args));
                }
            } else if let Some(data_obj) = node_obj.get_mut("data").and_then(Value::as_object_mut) {
                // Brand new step: strip any literal `[hidden]` / `[redacted...]` placeholders.
                if let Some(args_obj) = data_obj.get_mut("arguments").and_then(Value::as_object_mut)
                {
                    args_obj.retain(|_, val| !is_read_back_hidden(val));
                }
            }
        }
    }

    // Index existing edge IDs by (source, sourceHandle, target) so unchanged edges keep their IDs.
    let mut existing_edge_ids: HashMap<(String, String, String), String> = HashMap::new();
    for edge in &existing_edges {
        if let (Some(id), Some(source), Some(target)) = (
            edge.get("id").and_then(Value::as_str),
            edge.get("source").and_then(Value::as_str),
            edge.get("target").and_then(Value::as_str),
        ) {
            let handle = edge
                .get("sourceHandle")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            existing_edge_ids.insert(
                (source.to_string(), handle, target.to_string()),
                id.to_string(),
            );
        }
    }

    if let Some(edges) = new_graph.get_mut("edges").and_then(Value::as_array_mut) {
        for edge in edges.iter_mut() {
            let Some(edge_obj) = edge.as_object_mut() else {
                continue;
            };
            if let Some(source) = edge_obj
                .get("source")
                .and_then(Value::as_str)
                .and_then(|s| node_id_remap.get(s))
                .cloned()
            {
                edge_obj.insert("source".to_string(), Value::String(source));
            }
            if let Some(target) = edge_obj
                .get("target")
                .and_then(Value::as_str)
                .and_then(|t| node_id_remap.get(t))
                .cloned()
            {
                edge_obj.insert("target".to_string(), Value::String(target));
            }
            let key = (
                edge_obj
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                edge_obj
                    .get("sourceHandle")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                edge_obj
                    .get("target")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            );
            if let Some(existing_id) = existing_edge_ids.get(&key) {
                edge_obj.insert("id".to_string(), Value::String(existing_id.clone()));
            }
        }
    }

    new_graph
}

fn strip_hidden_arguments_without_existing(mut graph: Value) -> Value {
    if let Some(nodes) = graph.get_mut("nodes").and_then(Value::as_array_mut) {
        for node in nodes.iter_mut() {
            if let Some(args_obj) = node
                .pointer_mut("/data/arguments")
                .and_then(Value::as_object_mut)
            {
                args_obj.retain(|_, val| !is_read_back_hidden(val));
            }
        }
    }
    graph
}

/// Computes deterministic step and connection parts of a workflow graph (`seeWorkflowParts`).
pub fn workflow_graph_parts(graph: Option<&Value>) -> Vec<RecordPartSeen> {
    let Some(graph) = graph else {
        return Vec::new();
    };
    let nodes = graph
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let edges = graph
        .get("edges")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut step_by_node_id: HashMap<String, String> = HashMap::new();
    let mut parts = Vec::new();

    for node in &nodes {
        let Some(data) = node.get("data").and_then(Value::as_object) else {
            continue;
        };
        if data.get("nodeType").and_then(Value::as_str) == Some("PlaceholderNode") {
            continue;
        }
        let Some(step_id) = data
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if let Some(node_id) = node.get("id").and_then(Value::as_str) {
            step_by_node_id.insert(node_id.to_string(), step_id.to_string());
        }
        let component_id = data.get("metadataId").and_then(Value::as_str).unwrap_or("");
        let mut normalized_args = Map::new();
        if let Some(args) = data.get("arguments").and_then(Value::as_object) {
            for (k, v) in args {
                if !v.is_null() && v.as_str() != Some("") {
                    normalized_args.insert(k.clone(), v.clone());
                }
            }
        }
        let fp = short_digest(&canonical_json(&json!({
            "componentId": component_id,
            "arguments": normalized_args,
        })));
        parts.push(RecordPartSeen {
            id: format!("step:{step_id}"),
            fingerprint: Some(fp),
        });
    }

    let mut seen_edges = HashSet::new();
    for edge in &edges {
        let (Some(src), Some(dst)) = (
            edge.get("source")
                .and_then(Value::as_str)
                .and_then(|s| step_by_node_id.get(s)),
            edge.get("target")
                .and_then(Value::as_str)
                .and_then(|t| step_by_node_id.get(t)),
        ) else {
            continue;
        };
        let handle = edge
            .get("sourceHandle")
            .and_then(Value::as_str)
            .unwrap_or("");
        let key = format!("connection:{}", canonical_json(&json!([src, handle, dst])));
        if seen_edges.insert(key.clone()) {
            parts.push(RecordPartSeen {
                id: key,
                fingerprint: Some("connected".to_string()),
            });
        }
    }
    parts
}

/// Builds a `RecordSeen` snapshot for a workflow (`AIChatRecordSeenType.Workflow`).
pub fn workflow_record_seen(workflow_id: Uuid, revision: i64, graph: Option<&Value>) -> RecordSeen {
    RecordSeen {
        record_type: RecordSeenType::Workflow,
        record_id: workflow_id.to_string(),
        revision,
        parts: workflow_graph_parts(graph),
        is_partial: None,
        lines_shown: None,
        from_earlier_answer: None,
        from_left_out_result: None,
    }
}

/// Normalizes a repository file path (`normalizeCodeFilePath`).
pub fn normalize_code_file_path(path: &str) -> String {
    path.trim().trim_start_matches('/').to_string()
}

/// Normalizes a Git branch name (`normalizeCodeBranchName`).
pub fn normalize_code_branch_name(branch: &str) -> String {
    let trimmed = branch.trim();
    trimmed
        .strip_prefix("refs/heads/")
        .unwrap_or(trimmed)
        .to_string()
}

/// Canonical `RecordSeen.recordId` for a code file (`getCodeFileRecordId`).
pub fn code_file_record_id(repo_id: Uuid, branch: &str, file_path: &str) -> Option<String> {
    let repo = repo_id.to_string().to_ascii_lowercase();
    let branch = normalize_code_branch_name(branch);
    let path = normalize_code_file_path(file_path);
    if branch.is_empty() || branch.contains(':') || path.is_empty() {
        return None;
    }
    Some(format!("{repo}:{branch}:{path}"))
}

/// Parses `showing lines X-Y of Z` from `read_code_file`'s header text.
pub fn parse_code_read_lines_shown(text: &str) -> Option<LinesShown> {
    for line in text.lines().take(5) {
        if let Some(rest) = line.trim().strip_prefix("showing lines ") {
            let (range_part, total_part) = rest.split_once(" of ")?;
            let (first_s, last_s) = range_part.split_once('-')?;
            let first: usize = first_s.trim().parse().ok()?;
            let last: usize = last_s.trim().parse().ok()?;
            let line_count: usize = total_part.split_whitespace().next()?.trim().parse().ok()?;
            return Some(LinesShown {
                line_count,
                ranges: vec![LineRange { first, last }],
            });
        }
    }
    None
}

/// Builds a `RecordSeen` snapshot for one code file (`seeCodeFile`).
pub fn code_file_record_seen(
    repo_id: Uuid,
    branch: &str,
    file_path: &str,
    fingerprint_source: &str,
    lines_shown: Option<LinesShown>,
) -> Option<RecordSeen> {
    let record_id = code_file_record_id(repo_id, branch, file_path)?;
    Some(RecordSeen {
        record_type: RecordSeenType::CodeFile,
        record_id,
        revision: 0,
        parts: vec![RecordPartSeen {
            id: "version".to_string(),
            fingerprint: Some(short_digest(fingerprint_source)),
        }],
        is_partial: None,
        lines_shown,
        from_earlier_answer: None,
        from_left_out_result: None,
    })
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

/// Deduplicates and merges `RecordSeen` entries oldest-first (`getLatestAIChatRecordsSeen`),
/// keeping the latest snapshot per `(record_type, record_id)` while merging line ranges for
/// consecutive reads of the same file version in the current turn.
pub fn latest_records_seen(records: Vec<RecordSeen>) -> Vec<RecordSeen> {
    let mut order: Vec<(RecordSeenType, String)> = Vec::new();
    let mut by_key: HashMap<(RecordSeenType, String), RecordSeen> = HashMap::new();

    for rec in records {
        let key = (rec.record_type, rec.record_id.clone());
        match by_key.get_mut(&key) {
            None => {
                order.push(key.clone());
                by_key.insert(key, rec);
            }
            Some(prev) => {
                if rec.record_type == RecordSeenType::CodeFile
                    && prev.from_earlier_answer != Some(true)
                    && rec.from_earlier_answer != Some(true)
                {
                    // Merge line ranges when reading multiple windows of the same file in one turn.
                    if let (Some(prev_lines), Some(new_lines)) =
                        (&mut prev.lines_shown, &rec.lines_shown)
                    {
                        if prev_lines.line_count == new_lines.line_count {
                            prev_lines.ranges.extend_from_slice(&new_lines.ranges);
                            prev.parts = rec.parts;
                            continue;
                        }
                    }
                }
                *prev = rec;
            }
        }
    }

    order
        .into_iter()
        .filter_map(|k| by_key.remove(&k))
        .collect()
}

/// Checks whether all lines `1..=line_count` are covered by `ranges`.
fn covers_all_lines(lines: &LinesShown) -> bool {
    if lines.line_count == 0 {
        return true;
    }
    let mut sorted = lines.ranges.clone();
    sorted.sort_by_key(|r| (r.first, r.last));
    let mut covered_until = 0usize;
    for r in sorted {
        if r.first > covered_until + 1 {
            return false;
        }
        covered_until = covered_until.max(r.last);
        if covered_until >= lines.line_count {
            return true;
        }
    }
    covered_until >= lines.line_count
}

/// Checks whether updating `workflow_id` would overwrite unseen workflow state
/// (`WorkflowDraftSeen.ts::findWorkflowStepsUndoneUnseen`). Returns `Some(reason)` when the
/// change must ask for approval even in `AutoRun`.
pub fn check_workflow_unseen_changes(
    records_seen: &[RecordSeen],
    workflow_id: Uuid,
    current_revision: i64,
    current_graph: Option<&Value>,
) -> Option<String> {
    let current_parts = workflow_graph_parts(current_graph);
    // An empty workflow with no steps has nothing unseen to overwrite.
    if current_parts.is_empty() {
        return None;
    }
    let wid_str = workflow_id.to_string();
    let seen = records_seen.iter().rev().find(|rec| {
        rec.record_type == RecordSeenType::Workflow && rec.record_id.eq_ignore_ascii_case(&wid_str)
    });
    let Some(seen) = seen else {
        return Some(
            "Ask AI has not read this workflow's current steps in this conversation; review the change before approving."
                .to_string(),
        );
    };
    if seen.revision != current_revision {
        let seen_map: HashMap<&str, Option<&str>> = seen
            .parts
            .iter()
            .map(|p| (p.id.as_str(), p.fingerprint.as_deref()))
            .collect();
        let changed = current_parts
            .iter()
            .any(|p| seen_map.get(p.id.as_str()).copied().flatten() != p.fingerprint.as_deref())
            || seen.parts.len() != current_parts.len();
        if changed {
            return Some(format!(
                "This workflow was saved since Ask AI last read it (revision {} vs {}). Review the change before approving.",
                current_revision, seen.revision
            ));
        }
    }
    None
}

/// Checks whether code file writes touch files Ask AI did not read whole in this turn
/// (`CodeFileSeen.ts`, `CodeWriteTools.ts:1084,1245-1265`). Returns `Some(reason)` when
/// approval is required even in `AutoRun`.
pub fn check_code_files_unseen(
    records_seen: &[RecordSeen],
    repo_id: Uuid,
    target_branch: &str,
    file_paths: &[String],
) -> Option<String> {
    let branch = normalize_code_branch_name(target_branch);
    let mut unseen_paths = Vec::new();
    let mut partial_paths = Vec::new();
    let mut earlier_turn_paths = Vec::new();

    for raw_path in file_paths {
        let path = normalize_code_file_path(raw_path);
        let Some(rec_id) = code_file_record_id(repo_id, &branch, &path) else {
            unseen_paths.push(path);
            continue;
        };
        let seen = records_seen
            .iter()
            .rev()
            .find(|rec| rec.record_type == RecordSeenType::CodeFile && rec.record_id == rec_id);
        match seen {
            None => unseen_paths.push(path),
            Some(rec) if rec.from_earlier_answer == Some(true) => earlier_turn_paths.push(path),
            Some(rec) if rec.from_left_out_result == Some(true) => earlier_turn_paths.push(path),
            Some(rec) => {
                if let Some(lines) = &rec.lines_shown {
                    if !covers_all_lines(lines) {
                        partial_paths.push(path);
                    }
                }
            }
        }
    }

    if !unseen_paths.is_empty() {
        return Some(format!(
            "Ask AI did not read {} on branch {branch} in this turn; review the diff before approving.",
            unseen_paths.join(", ")
        ));
    }
    if !earlier_turn_paths.is_empty() {
        return Some(format!(
            "Ask AI last read {} in an earlier answer and does not have the current contents in hand; review before approving.",
            earlier_turn_paths.join(", ")
        ));
    }
    if !partial_paths.is_empty() {
        return Some(format!(
            "Ask AI read only part of {} on branch {branch}; review before approving so unread lines are not dropped.",
            partial_paths.join(", ")
        ));
    }
    None
}

/// Builds the `_workflowDraftProposedOn` payload stamped on prepared `update_workflow` arguments.
pub fn build_workflow_proposed_on(revision: i64, graph: Option<&Value>) -> Value {
    let steps: Vec<Value> = workflow_graph_parts(graph)
        .into_iter()
        .filter_map(|p| {
            p.id.strip_prefix("step:").map(|step_id| {
                json!({
                    "id": step_id,
                    "fingerprint": p.fingerprint,
                })
            })
        })
        .collect();
    json!({
        "graphRevision": revision,
        "steps": steps,
    })
}

/// Runs before `TurnActionGate` decides whether an action can run unattended in `AutoRun`:
/// - For `update_workflow`: reads the current workflow (`graph`, `graphRevision`), overwrites any
///   model-supplied `_workflowDraftProposedOn` with OneUptime's own snapshot, and checks whether
///   the workflow has unseen changes (returning `force_ask = true` if so).
/// - For `open_code_pull_request` / `commit_code_to_branch`: checks whether every file being
///   written was seen whole in hand during this turn (returning `force_ask = true` if not).
pub(crate) async fn prepare_record_seen_guard(
    tool_name: &str,
    args: &mut Map<String, Value>,
    ctx: &SetupActionContext,
    records_seen: &[RecordSeen],
) -> (bool, Option<String>) {
    match tool_name {
        "update_workflow" => {
            // Never trust a model-supplied proposedOn snapshot (`WorkflowBuilderTools.ts:1836`).
            args.remove(WORKFLOW_DRAFT_PROPOSED_ON_KEY);
            let Some(workflow_id) = args
                .get("workflowId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
            else {
                return (false, None);
            };
            let has_steps = args.get("steps").and_then(Value::as_array).is_some();
            if !has_steps {
                return (false, None);
            }
            let Some(table) = find_table("Workflow") else {
                return (true, Some("Could not verify workflow state.".to_string()));
            };
            let mut select = Map::new();
            for col in ["_id", "graph", "graphRevision"] {
                select.insert(col.to_string(), Value::Bool(true));
            }
            let row = match ctx
                .service
                .find_one_updatable_by_id(table, workflow_id, &select, &ctx.props)
                .await
            {
                Ok(Some(row)) => row,
                _ => return (false, None),
            };
            let revision = row
                .get("graphRevision")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let existing_graph = row.get("graph");
            args.insert(
                WORKFLOW_DRAFT_PROPOSED_ON_KEY.to_string(),
                build_workflow_proposed_on(revision, existing_graph),
            );
            if let Some(reason) =
                check_workflow_unseen_changes(records_seen, workflow_id, revision, existing_graph)
            {
                return (true, Some(reason));
            }
            (false, None)
        }
        "open_code_pull_request" | "commit_code_to_branch" => {
            let file_paths: Vec<String> = args
                .get("changes")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.get("filePath").and_then(Value::as_str))
                        .map(normalize_code_file_path)
                        .filter(|p| !p.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if file_paths.is_empty() {
                return (false, None);
            }
            let Some((repo_id, main_branch)) = resolve_repo_for_seen(ctx, args).await else {
                return (
                    true,
                    Some("Could not verify repository files seen before writing.".to_string()),
                );
            };
            let target_branch = if tool_name == "commit_code_to_branch" {
                args.get("branchName")
                    .and_then(Value::as_str)
                    .map(normalize_code_branch_name)
                    .filter(|b| !b.is_empty())
                    .unwrap_or(main_branch)
            } else {
                main_branch
            };
            if let Some(reason) =
                check_code_files_unseen(records_seen, repo_id, &target_branch, &file_paths)
            {
                return (true, Some(reason));
            }
            (false, None)
        }
        _ => (false, None),
    }
}

async fn resolve_repo_for_seen(
    ctx: &SetupActionContext,
    args: &Map<String, Value>,
) -> Option<(Uuid, String)> {
    let table = find_table("CodeRepository")?;
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("mainBranchName".to_string(), Value::Bool(true));
    let row = if let Some(repo_id) = args
        .get("repositoryId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    {
        ctx.service
            .find_one_by_id(table, repo_id, Some(&select), &ctx.props)
            .await
            .ok()??
    } else {
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        let found = ctx
            .service
            .find_by(table, query, Some(&select), None, 0, 2, &ctx.props, false)
            .await
            .ok()?;
        if found.rows.len() != 1 {
            return None;
        }
        found.rows.into_iter().next()?
    };
    let id = row
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())?;
    let branch = row
        .get("mainBranchName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_string();
    Some((id, branch))
}

/// Builds the `"recordSeen"` citation payload after a workflow or code tool succeeds.
pub(crate) async fn record_seen_for_tool_result(
    tool_name: &str,
    args: &Map<String, Value>,
    result_text: &str,
    ctx: Option<&SetupActionContext>,
) -> Option<Value> {
    let ctx = ctx?;
    match tool_name {
        "query_workflows" => {
            let include_steps = args
                .get("includeSteps")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let single_id = args
                .get("workflowId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok());
            if !include_steps && single_id.is_none() {
                return None;
            }
            let table = find_table("Workflow")?;
            let mut select = Map::new();
            for col in ["_id", "graph", "graphRevision"] {
                select.insert(col.to_string(), Value::Bool(true));
            }
            let mut seen = Vec::new();
            if let Some(wid) = single_id {
                if let Ok(Some(row)) = ctx
                    .service
                    .find_one_by_id(table, wid, Some(&select), &ctx.props)
                    .await
                {
                    let rev = row
                        .get("graphRevision")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    seen.push(workflow_record_seen(wid, rev, row.get("graph")));
                }
            } else {
                let mut query = Map::new();
                query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
                if let Ok(found) = ctx
                    .service
                    .find_by(table, query, Some(&select), None, 0, 15, &ctx.props, false)
                    .await
                {
                    for row in found.rows {
                        if let Some(wid) = row
                            .get("_id")
                            .and_then(Value::as_str)
                            .and_then(|s| Uuid::parse_str(s).ok())
                        {
                            let rev = row
                                .get("graphRevision")
                                .and_then(Value::as_i64)
                                .unwrap_or(0);
                            seen.push(workflow_record_seen(wid, rev, row.get("graph")));
                        }
                    }
                }
            }
            if seen.is_empty() {
                None
            } else if seen.len() == 1 {
                serde_json::to_value(&seen[0]).ok()
            } else {
                serde_json::to_value(&seen).ok()
            }
        }
        "update_workflow" | "create_workflow" => {
            let wid = args
                .get("workflowId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
                .or_else(|| {
                    serde_json::from_str::<Value>(result_text)
                        .ok()
                        .and_then(|v| {
                            v.get("workflowId")
                                .and_then(Value::as_str)
                                .and_then(|s| Uuid::parse_str(s).ok())
                        })
                })?;
            let table = find_table("Workflow")?;
            let mut select = Map::new();
            for col in ["_id", "graph", "graphRevision"] {
                select.insert(col.to_string(), Value::Bool(true));
            }
            let row = ctx
                .service
                .find_one_by_id(table, wid, Some(&select), &ctx.props)
                .await
                .ok()??;
            let rev = row
                .get("graphRevision")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            serde_json::to_value(workflow_record_seen(wid, rev, row.get("graph"))).ok()
        }
        "read_code_file" => {
            let file_path = args.get("filePath").and_then(Value::as_str)?;
            let (repo_id, main_branch) = resolve_repo_for_seen(ctx, args).await?;
            let branch = args
                .get("branchName")
                .and_then(Value::as_str)
                .map(normalize_code_branch_name)
                .filter(|b| !b.is_empty())
                .unwrap_or(main_branch);
            let lines_shown = parse_code_read_lines_shown(result_text);
            let rec = code_file_record_seen(repo_id, &branch, file_path, result_text, lines_shown)?;
            serde_json::to_value(rec).ok()
        }
        "commit_code_to_branch" | "open_code_pull_request" => {
            let (repo_id, main_branch) = resolve_repo_for_seen(ctx, args).await?;
            let branch = if tool_name == "commit_code_to_branch" {
                args.get("branchName")
                    .and_then(Value::as_str)
                    .map(normalize_code_branch_name)
                    .filter(|b| !b.is_empty())
                    .unwrap_or(main_branch)
            } else {
                serde_json::from_str::<Value>(result_text)
                    .ok()
                    .and_then(|v| {
                        v.get("branchName")
                            .and_then(Value::as_str)
                            .map(normalize_code_branch_name)
                    })
                    .filter(|b| !b.is_empty())
                    .unwrap_or(main_branch)
            };
            let changes = args.get("changes").and_then(Value::as_array)?;
            let mut seen = Vec::new();
            for item in changes {
                if let (Some(path), Some(content)) = (
                    item.get("filePath").and_then(Value::as_str),
                    item.get("content").and_then(Value::as_str),
                ) {
                    if let Some(rec) = code_file_record_seen(repo_id, &branch, path, content, None)
                    {
                        seen.push(rec);
                    }
                }
            }
            if seen.is_empty() {
                None
            } else {
                serde_json::to_value(seen).ok()
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
    use ou_db_pg::{
        InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
        UserTenantAccessPermission,
    };
    use ou_workflow::builder::{build_graph_from_draft, read_workflow_draft};

    use super::*;

    #[test]
    fn merge_graph_with_existing_preserves_secrets_omitted_args_and_positions() {
        let existing_graph = json!({
            "nodes": [
                {
                    "id": "node-trigger-1",
                    "type": "node",
                    "position": { "x": 120, "y": 240 },
                    "data": {
                        "id": "start",
                        "nodeType": "Node",
                        "componentType": "Trigger",
                        "metadataId": "manual",
                        "internalId": "internal-start",
                        "arguments": {},
                        "returnValues": {}
                    }
                },
                {
                    "id": "node-webhook-1",
                    "type": "node",
                    "position": { "x": 450, "y": 510 },
                    "data": {
                        "id": "notify",
                        "nodeType": "Node",
                        "componentType": "Component",
                        "metadataId": "slack-send-message-to-channel",
                        "internalId": "internal-notify",
                        "arguments": {
                            "webhook-url": "https://hooks.slack.com/services/REAL/SECRET/TOKEN",
                            "text": "old message"
                        },
                        "returnValues": {}
                    }
                }
            ],
            "edges": [
                {
                    "id": "edge-existing-1",
                    "source": "node-trigger-1",
                    "target": "node-webhook-1",
                    "sourceHandle": "execute",
                    "targetHandle": "in"
                }
            ]
        });

        let args = json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                {
                    "id": "notify",
                    "componentId": "slack-send-message-to-channel",
                    "arguments": {
                        "webhook-url": "[hidden]",
                        "text": "updated alert text"
                    }
                }
            ],
            "connections": [
                { "from": "start", "to": "notify", "fromOutput": "execute" }
            ]
        });
        let draft = read_workflow_draft(args.as_object().unwrap_or(&Map::new()));
        let mut next = 0usize;
        let mut gen = || {
            next += 1;
            format!("fresh-{next}")
        };
        let raw = build_graph_from_draft(&draft, &mut gen);
        let merged = merge_graph_with_existing(raw, &draft, Some(&existing_graph));

        let nodes = merged["nodes"].as_array().cloned().unwrap_or_default();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0]["id"], json!("node-trigger-1"));
        assert_eq!(nodes[0]["position"], json!({ "x": 120, "y": 240 }));
        assert_eq!(nodes[1]["id"], json!("node-webhook-1"));
        assert_eq!(nodes[1]["position"], json!({ "x": 450, "y": 510 }));
        assert_eq!(nodes[1]["data"]["internalId"], json!("internal-notify"));
        assert_eq!(
            nodes[1]["data"]["arguments"]["webhook-url"],
            json!("https://hooks.slack.com/services/REAL/SECRET/TOKEN")
        );
        assert_eq!(
            nodes[1]["data"]["arguments"]["text"],
            json!("updated alert text")
        );

        let edges = merged["edges"].as_array().cloned().unwrap_or_default();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0]["id"], json!("edge-existing-1"));
        assert_eq!(edges[0]["source"], json!("node-trigger-1"));
        assert_eq!(edges[0]["target"], json!("node-webhook-1"));

        // Omitted arguments on existing step keep all saved arguments verbatim!
        let omitted_args = json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "notify", "componentId": "slack-send-message-to-channel" }
            ],
            "connections": [
                { "from": "start", "to": "notify", "fromOutput": "execute" }
            ]
        });
        let draft2 = read_workflow_draft(omitted_args.as_object().unwrap_or(&Map::new()));
        let raw2 = build_graph_from_draft(&draft2, &mut gen);
        let merged2 = merge_graph_with_existing(raw2, &draft2, Some(&existing_graph));
        assert_eq!(
            merged2["nodes"][1]["data"]["arguments"]["webhook-url"],
            json!("https://hooks.slack.com/services/REAL/SECRET/TOKEN")
        );
        assert_eq!(
            merged2["nodes"][1]["data"]["arguments"]["text"],
            json!("old message")
        );

        // Redacted placeholder is also restored from existing!
        assert!(is_read_back_hidden(&json!("[hidden]")));
        assert!(is_read_back_hidden(&json!("prefix [redacted-ip] suffix")));
        assert!(!is_read_back_hidden(&json!("normal text")));
    }

    #[test]
    fn records_seen_checks_workflow_revisions_and_code_file_line_coverage() -> Result<(), String> {
        let wid = Uuid::from_u128(1);
        let graph_v1 = json!({
            "nodes": [{
                "id": "n1",
                "data": { "id": "s1", "metadataId": "manual", "arguments": { "a": "1" } }
            }],
            "edges": []
        });
        let graph_v2 = json!({
            "nodes": [{
                "id": "n1",
                "data": { "id": "s1", "metadataId": "manual", "arguments": { "a": "2" } }
            }],
            "edges": []
        });

        // Unseen workflow -> requires approval.
        assert!(check_workflow_unseen_changes(&[], wid, 1, Some(&graph_v1)).is_some());

        // Seen at rev 1, unchanged -> no warning.
        let seen_v1 = workflow_record_seen(wid, 1, Some(&graph_v1));
        assert!(check_workflow_unseen_changes(
            std::slice::from_ref(&seen_v1),
            wid,
            1,
            Some(&graph_v1)
        )
        .is_none());

        // Saved to rev 2 with changed args -> warning!
        assert!(check_workflow_unseen_changes(&[seen_v1], wid, 2, Some(&graph_v2)).is_some());

        // Code files: partial read -> warning; combined reads covering whole file -> clean!
        let repo_id = Uuid::from_u128(2);
        let parsed = parse_code_read_lines_shown(
            "file: src/a.ts\nrepository: acme/api@main\nshowing lines 1-50 of 100\n",
        );
        assert_eq!(
            parsed,
            Some(LinesShown {
                line_count: 100,
                ranges: vec![LineRange { first: 1, last: 50 }]
            })
        );

        let part1 = code_file_record_seen(repo_id, "main", "/src/a.ts", "body", parsed)
            .ok_or_else(|| "valid code file record".to_string())?;
        assert!(check_code_files_unseen(
            std::slice::from_ref(&part1),
            repo_id,
            "main",
            &["src/a.ts".to_string()]
        )
        .is_some());

        let part2 = code_file_record_seen(
            repo_id,
            "main",
            "src/a.ts",
            "body",
            Some(LinesShown {
                line_count: 100,
                ranges: vec![LineRange {
                    first: 51,
                    last: 100,
                }],
            }),
        )
        .ok_or_else(|| "valid code file record".to_string())?;
        let merged = latest_records_seen(vec![part1, part2]);
        assert!(
            check_code_files_unseen(&merged, repo_id, "main", &["src/a.ts".to_string()]).is_none()
        );

        // Earlier answer records require approval because lines are no longer in hand.
        let earlier = mark_from_earlier_answers(&merged);
        assert!(
            check_code_files_unseen(&earlier, repo_id, "main", &["src/a.ts".to_string()]).is_some()
        );

        // Left-out result records and invalid branch/path also require approval.
        let mut left_out = merged;
        left_out[0].from_left_out_result = Some(true);
        assert!(
            check_code_files_unseen(&left_out, repo_id, "main", &["src/a.ts".to_string()])
                .is_some()
        );
        assert!(check_code_files_unseen(
            &left_out,
            repo_id,
            "bad:branch",
            &["src/a.ts".to_string()]
        )
        .is_some());
        assert!(code_file_record_id(repo_id, "refs/heads/main", "/a/b.rs").is_some());
        assert!(code_file_record_id(repo_id, "", "a.rs").is_none());
        assert!(code_file_record_id(repo_id, "main", "   ").is_none());
        assert!(covers_all_lines(&LinesShown {
            line_count: 0,
            ranges: Vec::new(),
        }));
        assert!(!covers_all_lines(&LinesShown {
            line_count: 10,
            ranges: vec![
                LineRange { first: 1, last: 3 },
                LineRange { first: 6, last: 10 }
            ],
        }));

        // Empty workflow graph has nothing unseen; extract_records_seen_from_citations handles both
        // single objects and arrays; merge_graph_with_existing handles None existing graph + new steps.
        assert!(check_workflow_unseen_changes(&[], wid, 1, None).is_none());
        let seen_same = workflow_record_seen(wid, 1, Some(&graph_v1));
        assert!(check_workflow_unseen_changes(
            std::slice::from_ref(&seen_same),
            wid,
            2,
            Some(&graph_v1)
        )
        .is_none());
        let cits = vec![
            json!({ "id": "C1", "recordSeen": seen_same }),
            json!({ "id": "C2", "recordSeen": [left_out[0]] }),
            json!({ "id": "C3" }),
        ];
        assert_eq!(extract_records_seen_from_citations(&cits).len(), 2);

        let no_existing_args = json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                {
                    "id": "n1",
                    "componentId": "log",
                    "arguments": { "value": "[hidden]", "extra": { "nested": [1, "[redacted-ip]"] } }
                }
            ],
            "connections": [{ "from": "start", "to": "n1", "fromOutput": "success" }]
        });
        let draft_no_ex = read_workflow_draft(no_existing_args.as_object().unwrap_or(&Map::new()));
        let mut idx = 0usize;
        let mut next_id = || {
            idx += 1;
            format!("id-{idx}")
        };
        let raw_no_ex = build_graph_from_draft(&draft_no_ex, &mut next_id);
        let stripped = merge_graph_with_existing(raw_no_ex, &draft_no_ex, None);
        assert!(stripped["nodes"][1]["data"]["arguments"]
            .get("value")
            .is_none());
        assert!(is_read_back_hidden(
            &json!({ "k": "a [redacted-secret] b" })
        ));

        // Brand-new step + PlaceholderNode in existing graph + workflow_graph_parts edge cases.
        let placeholder_graph = json!({
            "nodes": [
                { "id": "ph", "data": { "id": "ph", "nodeType": "PlaceholderNode" } },
                { "id": "bad", "data": { "id": "" } }
            ],
            "edges": [
                { "id": "e1", "source": "n1", "target": "n2" }
            ]
        });
        assert!(workflow_graph_parts(Some(&placeholder_graph)).is_empty());
        let raw_with_new = build_graph_from_draft(&draft_no_ex, &mut next_id);
        let merged_new =
            merge_graph_with_existing(raw_with_new, &draft_no_ex, Some(&placeholder_graph));
        assert_eq!(merged_new["nodes"].as_array().map(Vec::len), Some(2));
        assert!(canonical_json(&json!({"b": [2, 1], "a": true})).starts_with("{\"a\":true"));
        Ok(())
    }

    #[tokio::test]
    async fn prepare_and_record_seen_cover_workflows_and_code_tools_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
               VALUES ($1, 1, 'Seen Proj', $2, TRUE)"#,
        )
        .bind(project_id)
        .bind(format!("seen-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, $2, 'User', $3)"#,
        )
        .bind(user_id)
        .bind(format!("u-{}@example.test", user_id.simple()))
        .bind(format!("u-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        let wf_id = Uuid::new_v4();
        let wf2_id = Uuid::new_v4();
        let graph = json!({
            "nodes": [{
                "id": "n1",
                "data": { "id": "start", "metadataId": "manual", "arguments": {} }
            }],
            "edges": []
        });
        for (id, slug) in [(wf_id, "wf-1"), (wf2_id, "wf-2")] {
            sqlx::query(
                r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "graph", "graphRevision")
                   VALUES ($1, 1, $2, $3, $3, TRUE, $4, 1)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(slug)
            .bind(&graph)
            .execute(&pool)
            .await?;
        }

        let repo_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName")
               VALUES ($1, 1, $2, 'API', 'api', 'acme', 'api', 'GitHub', 'main')"#,
        )
        .bind(repo_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut props =
            InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
        props.user_tenant_access_permission.insert(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        let ctx = SetupActionContext {
            project_id,
            props,
            service,
            pool: pool.clone(),
            language: Some("en"),
            planned: Vec::new(),
            billing_enabled: false,
            products: None,
            public_origin: None,
            plan_limits: crate::setup_actions::plan_limits::PlanLimits::default(),
            is_outside_chat: false,
            run_feed: OnCallRunFeedRelay::default(),
            code_tasks: None,
            enterprise_features: None,
        };

        // 1. query_workflows without includeSteps -> None; with includeSteps (list) -> array of 2.
        assert!(
            record_seen_for_tool_result("query_workflows", &Map::new(), "{}", Some(&ctx))
                .await
                .is_none()
        );
        let list_args = json!({ "includeSteps": true })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let list_seen =
            record_seen_for_tool_result("query_workflows", &list_args, "{}", Some(&ctx))
                .await
                .ok_or("expected list recordSeen")?;
        assert_eq!(list_seen.as_array().map(Vec::len), Some(2));

        // 2. create_workflow extracts workflowId from result_text.
        let created_seen = record_seen_for_tool_result(
            "create_workflow",
            &Map::new(),
            &json!({ "workflowId": wf_id.to_string() }).to_string(),
            Some(&ctx),
        )
        .await
        .ok_or("expected create_workflow recordSeen")?;
        assert_eq!(created_seen["recordId"], json!(wf_id.to_string()));

        // 3. read_code_file auto-resolves single repository and captures lines_shown.
        let read_args = json!({ "filePath": "src/lib.rs", "branchName": "feat/x" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let read_seen_val = record_seen_for_tool_result(
            "read_code_file",
            &read_args,
            "file: src/lib.rs\nrepository: acme/api@feat/x\nshowing lines 1-20 of 20\n\n1: fn a() {}",
            Some(&ctx),
        )
        .await
        .ok_or("expected read_code_file recordSeen")?;
        let read_seen: RecordSeen = serde_json::from_value(read_seen_val)?;

        // 4. commit_code_to_branch: clean when seen whole on branch, forced-ask when unseen!
        let mut commit_args = json!({
            "branchName": "feat/x",
            "changes": [{ "filePath": "src/lib.rs", "content": "fn b() {}" }]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let (force_seen, _) = prepare_record_seen_guard(
            "commit_code_to_branch",
            &mut commit_args,
            &ctx,
            &[read_seen],
        )
        .await;
        assert!(!force_seen);
        let (force_unseen, _) =
            prepare_record_seen_guard("commit_code_to_branch", &mut commit_args, &ctx, &[]).await;
        assert!(force_unseen);

        // 5. record_seen_for_tool_result for commit_code_to_branch & open_code_pull_request.
        let commit_seen =
            record_seen_for_tool_result("commit_code_to_branch", &commit_args, "{}", Some(&ctx))
                .await
                .ok_or("expected commit recordSeen")?;
        assert_eq!(commit_seen.as_array().map(Vec::len), Some(1));
        let pr_seen = record_seen_for_tool_result(
            "open_code_pull_request",
            &commit_args,
            &json!({ "branchName": "oneuptime-ai/fix-1" }).to_string(),
            Some(&ctx),
        )
        .await
        .ok_or("expected PR recordSeen")?;
        assert_eq!(pr_seen.as_array().map(Vec::len), Some(1));

        // 6. Edge cases: update_workflow without steps / invalid id / unknown tool / multi-repo unresolved.
        let mut no_steps = json!({ "workflowId": wf_id.to_string(), "name": "Renamed" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            prepare_record_seen_guard("update_workflow", &mut no_steps, &ctx, &[]).await,
            (false, None)
        );
        let mut bad_wf = json!({ "workflowId": "not-a-uuid", "steps": [] })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            prepare_record_seen_guard("update_workflow", &mut bad_wf, &ctx, &[]).await,
            (false, None)
        );
        let mut empty_changes = Map::new();
        assert_eq!(
            prepare_record_seen_guard("open_code_pull_request", &mut empty_changes, &ctx, &[])
                .await,
            (false, None)
        );
        assert_eq!(
            prepare_record_seen_guard("unknown_tool", &mut empty_changes, &ctx, &[]).await,
            (false, None)
        );
        assert!(
            record_seen_for_tool_result("unknown_tool", &Map::new(), "", Some(&ctx))
                .await
                .is_none()
        );

        // Add a second repo so auto-resolution without repositoryId fails closed to force_ask.
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName")
               VALUES ($1, 1, $2, 'Web', 'web', 'acme', 'web', 'GitHub', 'main')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;
        let (force_ambig, _) =
            prepare_record_seen_guard("open_code_pull_request", &mut commit_args, &ctx, &[]).await;
        assert!(force_ambig);
        assert!(
            record_seen_for_tool_result("open_code_pull_request", &Map::new(), "{}", None)
                .await
                .is_none()
        );
        let mut with_repo_id = json!({
            "repositoryId": repo_id.to_string(),
            "changes": [{ "filePath": "src/lib.rs", "content": "fn c() {}" }]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let (force_with_id, _) =
            prepare_record_seen_guard("open_code_pull_request", &mut with_repo_id, &ctx, &[]).await;
        assert!(force_with_id);
        let single_wf = record_seen_for_tool_result(
            "query_workflows",
            json!({ "workflowId": wf_id.to_string() })
                .as_object()
                .unwrap_or(&Map::new()),
            "{}",
            Some(&ctx),
        )
        .await
        .ok_or("expected single workflow recordSeen")?;
        assert_eq!(single_wf["recordId"], json!(wf_id.to_string()));
        assert!(record_seen_for_tool_result(
            "query_workflows",
            json!({ "workflowId": Uuid::new_v4().to_string() })
                .as_object()
                .unwrap_or(&Map::new()),
            "{}",
            Some(&ctx),
        )
        .await
        .is_none());

        Ok(())
    }
}
