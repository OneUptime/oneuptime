//! Tracks what Ask AI has seen of workflows and repository files across turns
//! (`AIChatRecordSeen.ts`, `CodeFileSeen.ts`, `A4-T8-07`). What a workflow's parts are is
//! [`crate::workflow_draft::seen`].

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use ou_db_pg::find_table;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::ask_ai::actions::is_action;
use crate::setup_actions::SetupActionContext;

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
    fn is_in_hand(&self) -> bool {
        self.from_earlier_answer != Some(true) && self.from_left_out_result != Some(true)
    }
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

/// What the records say of each record they are of, oldest first (`getLatestAIChatRecordsSeen`):
/// of a file the last one, with the windows of it the model has in hand joined; of a workflow the
/// last one that showed the whole of it, and the changes the model saved itself since.
pub fn latest_records_seen(records: Vec<RecordSeen>) -> Vec<RecordSeen> {
    let mut order: Vec<(RecordSeenType, String)> = Vec::new();
    let mut by_key: HashMap<(RecordSeenType, String), Vec<RecordSeen>> = HashMap::new();

    for rec in records {
        let key = (rec.record_type, rec.record_id.clone());
        let kept = by_key.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            Vec::new()
        });
        if rec.record_type == RecordSeenType::Workflow {
            if rec.is_partial != Some(true) {
                *kept = vec![rec];
            } else if !kept.is_empty() {
                // Of a workflow it never saw, the steps it wrote itself say nothing of the rest.
                kept.push(rec);
            }
            continue;
        }
        if let Some(prev) = kept
            .last_mut()
            .filter(|prev| prev.is_in_hand() && rec.is_in_hand())
        {
            // Merge line ranges when reading multiple windows of the same file in one turn.
            if let (Some(prev_lines), Some(new_lines)) = (&mut prev.lines_shown, &rec.lines_shown) {
                if prev_lines.line_count == new_lines.line_count {
                    prev_lines.ranges.extend_from_slice(&new_lines.ranges);
                    prev.parts = rec.parts;
                    continue;
                }
            }
        }
        *kept = vec![rec];
    }

    order
        .into_iter()
        .filter_map(|key| by_key.remove(&key))
        .flatten()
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
    let mut left_out_paths = Vec::new();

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
            Some(rec) if rec.from_left_out_result == Some(true) => left_out_paths.push(path),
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
    if !left_out_paths.is_empty() {
        return Some(format!(
            "Ask AI read {} earlier in this answer and no longer has its text; review before approving.",
            left_out_paths.join(", ")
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

/// Why an action has to wait for a person even in Auto-run, where it writes files Ask AI did not
/// read whole in this turn: `open_code_pull_request` and `commit_code_to_branch`.
pub(crate) async fn unseen_files_guard(
    tool_name: &str,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
    records_seen: &[RecordSeen],
) -> Option<String> {
    if !matches!(
        tool_name,
        "open_code_pull_request" | "commit_code_to_branch"
    ) {
        return None;
    }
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
        return None;
    }
    let Some((repo_id, main_branch)) = resolve_repo_for_seen(ctx, args).await else {
        return Some("Could not verify repository files seen before writing.".to_string());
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
    check_code_files_unseen(records_seen, repo_id, &target_branch, &file_paths)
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

/// Builds the `"recordSeen"` citation payload after a code tool succeeds.
pub(crate) async fn record_seen_for_tool_result(
    tool_name: &str,
    args: &Map<String, Value>,
    result_text: &str,
    ctx: Option<&SetupActionContext>,
) -> Option<Value> {
    let ctx = ctx?;
    match tool_name {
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

    use super::*;
    use ou_db_pg::{
        InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
        UserTenantAccessPermission,
    };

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

    #[test]
    fn a_file_is_known_once_all_its_lines_were_read_in_this_turn() -> Result<(), String> {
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

        // A citation holds one record or several, and most hold none.
        let citations = vec![
            json!({ "id": "C1", "recordSeen": left_out[0] }),
            json!({ "id": "C2", "recordSeen": [left_out[0]] }),
            json!({ "id": "C3" }),
        ];
        assert_eq!(extract_records_seen_from_citations(&citations).len(), 2);
        Ok(())
    }

    /// A long answer leaves out its oldest results. The model no longer has the text of a file it
    /// read there, but it has what it wrote itself: its call holds that.
    #[test]
    fn a_read_whose_result_was_left_out_is_no_longer_in_hand() -> Result<(), String> {
        let repo_id = Uuid::from_u128(3);
        let window = |first, last| LinesShown {
            line_count: 100,
            ranges: vec![LineRange { first, last }],
        };
        let citation = |id: &str, tool: &str, shown: Option<LinesShown>| {
            let seen = code_file_record_seen(repo_id, "main", "src/a.ts", "body", shown)
                .ok_or_else(|| "a record of the file".to_string())?;
            Ok::<Value, String>(json!({ "id": id, "toolName": tool, "recordSeen": seen }))
        };
        let asks_about = |citations: &[Value], left_out: &[&str]| {
            let left_out: HashSet<String> = left_out.iter().map(|id| (*id).to_string()).collect();
            let seen = latest_records_seen(records_seen_in_turn(citations, &left_out));
            check_code_files_unseen(&seen, repo_id, "main", &["src/a.ts".to_string()])
        };
        let first = citation("C1", "read_code_file", Some(window(1, 50)))?;
        let rest = citation("C2", "read_code_file", Some(window(51, 100)))?;
        let read = [first.clone(), rest.clone()];
        assert_eq!(asks_about(&read, &[]), None);
        assert_eq!(asks_about(&read, &["C7"]), None);
        // Of a file read in two windows, the one left has only its part.
        assert!(asks_about(&read, &["C1"]).is_some_and(|why| why.contains("only part of src/a.ts")));
        let gone = asks_about(&read, &["C1", "C2"]);
        assert!(gone.is_some_and(|why| why.contains("no longer has its text")));
        // Read again, it is in hand.
        let again = [first, rest, citation("C3", "read_code_file", None)?];
        assert_eq!(asks_about(&again, &["C1", "C2"]), None);

        let wrote = [citation("C1", "commit_code_to_branch", None)?];
        assert_eq!(asks_about(&wrote, &["C1"]), None);
        Ok(())
    }

    #[tokio::test]
    async fn what_is_kept_of_the_files_a_chat_reads_and_writes(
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
            conversation: None,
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
            enterprise_features: None,
            page: None,
            project_llm: None,
            records_seen: None,
        };

        // read_code_file auto-resolves single repository and captures lines_shown.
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

        // A commit to the branch runs by itself once the file was read whole there, and asks when
        // it was not.
        let commit_args = json!({
            "branchName": "feat/x",
            "changes": [{ "filePath": "src/lib.rs", "content": "fn b() {}" }]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            unseen_files_guard("commit_code_to_branch", &commit_args, &ctx, &[read_seen]).await,
            None
        );
        assert!(
            unseen_files_guard("commit_code_to_branch", &commit_args, &ctx, &[])
                .await
                .is_some_and(|why| why.contains("did not read src/lib.rs on branch feat/x"))
        );

        // What a commit and a pull request wrote is known from then on.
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

        // Nothing is asked about a write of no file, nor about another action.
        assert_eq!(
            unseen_files_guard("open_code_pull_request", &Map::new(), &ctx, &[]).await,
            None
        );
        assert_eq!(
            unseen_files_guard("unknown_tool", &commit_args, &ctx, &[]).await,
            None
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
        assert!(
            unseen_files_guard("open_code_pull_request", &commit_args, &ctx, &[])
                .await
                .is_some()
        );
        assert!(
            record_seen_for_tool_result("open_code_pull_request", &Map::new(), "{}", None)
                .await
                .is_none()
        );
        let with_repo_id = json!({
            "repositoryId": repo_id.to_string(),
            "changes": [{ "filePath": "src/lib.rs", "content": "fn c() {}" }]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(
            unseen_files_guard("open_code_pull_request", &with_repo_id, &ctx, &[])
                .await
                .is_some_and(|why| why.contains("on branch main"))
        );

        Ok(())
    }
}
