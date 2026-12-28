//! READS WHAT A RUNNER SAYS A CODE TASK'S TURN ENDED WITH (Node's `CodeTaskOutcomeReader`).
//!
//! A Runner reports the AI's reply, the files the turn changed, their diff, and the branch
//! and pull request it pushed to, with the turn's Completed status
//! (`/ai-agent-task/update-task-status`). Nothing of it is taken on trust: every field is
//! checked, unknown fields are dropped, and every text is held to a length - a Runner is
//! another program, possibly older or newer than this server, and the report is kept on the
//! run and shown in the conversation.

use serde_json::{json, Map, Value};
use url::Url;

/// The longest reply kept, in characters.
pub const MAX_OUTCOME_SUMMARY_LENGTH: usize = 20_000;
/// The most changed files kept.
pub const MAX_OUTCOME_FILES: usize = 300;
/// The most files whose diff is kept.
pub const MAX_DIFF_FILES: usize = 100;
/// The longest diff of one file kept, in characters.
pub const MAX_FILE_PATCH_LENGTH: usize = 20_000;
/// The longest diff of them all, in characters.
pub const MAX_DIFF_LENGTH: usize = 200_000;
const MAX_PATH_LENGTH: usize = 1_000;
const MAX_BRANCH_LENGTH: usize = 255;
const MAX_URL_LENGTH: usize = 2_000;

/// JavaScript's `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// What a turn ended with, as it is kept on its run (`CodeTaskOutcomeRead`).
#[derive(Debug, Clone, PartialEq)]
pub struct CodeTaskOutcomeRead {
    /// The reply, the files changed and where they went (`AIRun.taskOutcome`).
    pub outcome: Value,
    /// The files' diff (`AIRun.codeChanges`), when the report carried one.
    pub changes: Option<Value>,
    /// Whether the AI asked the person something (`AIRun.needsUserInput`).
    pub needs_input: bool,
}

fn cut_to(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn read_text(raw: Option<&Value>, max: usize) -> Option<String> {
    raw.and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| cut_to(text, max))
}

/// A count: none, or one JavaScript could not hold exactly, is 0.
fn read_count(raw: Option<&Value>) -> i64 {
    raw.and_then(Value::as_i64)
        .filter(|count| (0..=MAX_SAFE_INTEGER).contains(count))
        .unwrap_or(0)
}

/// An http(s) address, or nothing.
fn read_web_address(raw: Option<&Value>) -> Option<String> {
    let url = raw
        .and_then(Value::as_str)
        .filter(|text| text.chars().count() <= MAX_URL_LENGTH)
        .and_then(|text| Url::parse(text).ok())?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

fn read_file(raw: &Value) -> Option<Map<String, Value>> {
    let entry = raw.as_object()?;
    let path = read_text(entry.get("path"), MAX_PATH_LENGTH)?;
    let status = entry
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| matches!(*status, "Added" | "Modified" | "Deleted" | "Renamed"))
        .unwrap_or("Modified");
    let mut file = Map::new();
    file.insert("path".to_string(), json!(path));
    file.insert("status".to_string(), json!(status));
    file.insert(
        "additions".to_string(),
        json!(read_count(entry.get("additions"))),
    );
    file.insert(
        "deletions".to_string(),
        json!(read_count(entry.get("deletions"))),
    );
    if let Some(previous) = read_text(entry.get("previousPath"), MAX_PATH_LENGTH) {
        file.insert("previousPath".to_string(), json!(previous));
    }
    Some(file)
}

fn read_changes(raw: Option<&Value>) -> Option<Value> {
    let changes = raw?.as_object()?;
    let entries = changes.get("files")?.as_array()?;
    let mut is_truncated =
        changes.get("isTruncated") == Some(&Value::Bool(true)) || entries.len() > MAX_DIFF_FILES;
    let mut budget = MAX_DIFF_LENGTH;
    let mut files = Vec::new();
    for entry in entries.iter().take(MAX_DIFF_FILES) {
        let Some(mut file) = read_file(entry) else {
            continue;
        };
        let mut is_patch_truncated = entry.get("isPatchTruncated") == Some(&Value::Bool(true));
        let patch = entry.get("patch").and_then(Value::as_str).map(|patch| {
            let allowed = MAX_FILE_PATCH_LENGTH.min(budget);
            let length = patch.chars().count();
            if length > allowed {
                is_patch_truncated = true;
                is_truncated = true;
            }
            budget -= length.min(allowed);
            cut_to(patch, allowed)
        });
        file.insert("patch".to_string(), json!(patch));
        if is_patch_truncated {
            file.insert("isPatchTruncated".to_string(), json!(true));
        }
        files.push(Value::Object(file));
    }
    Some(json!({ "files": files, "isTruncated": is_truncated }))
}

/// Reads the `outcome` of a status report (`CodeTaskOutcomeReader.read`); none when it
/// carried none, or one that is not an object - the turn is then kept as a turn of an older
/// Runner.
pub fn read_code_task_outcome(raw: Option<&Value>) -> Option<CodeTaskOutcomeRead> {
    let report = raw?.as_object()?;
    let summary = report
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let summary = if summary.chars().count() > MAX_OUTCOME_SUMMARY_LENGTH {
        format!(
            "{}\n… (truncated)",
            cut_to(summary, MAX_OUTCOME_SUMMARY_LENGTH)
        )
    } else {
        summary.to_string()
    };
    let files: Vec<Value> = report
        .get("filesChanged")
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .take(MAX_OUTCOME_FILES)
                .filter_map(read_file)
                .map(Value::Object)
                .collect()
        })
        .unwrap_or_default();
    let mut outcome = Map::new();
    outcome.insert("summary".to_string(), json!(summary));
    outcome.insert("filesChanged".to_string(), json!(files));
    if let Some(branch) = read_text(report.get("branchName"), MAX_BRANCH_LENGTH) {
        outcome.insert("branchName".to_string(), json!(branch));
    }
    let number = read_count(report.get("pullRequestNumber"));
    if number > 0 {
        outcome.insert("pullRequestNumber".to_string(), json!(number));
    }
    if let Some(url) = read_web_address(report.get("pullRequestUrl")) {
        outcome.insert("pullRequestUrl".to_string(), json!(url));
    }
    if let Some(opened) = report.get("openedPullRequest").and_then(Value::as_bool) {
        outcome.insert("openedPullRequest".to_string(), json!(opened));
    }
    Some(CodeTaskOutcomeRead {
        outcome: Value::Object(outcome),
        changes: read_changes(report.get("changes")),
        needs_input: report.get("needsInput") == Some(&Value::Bool(true)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_report_is_kept_field_by_field() -> TestResult {
        let read = read_code_task_outcome(Some(&json!({
            "summary": "Guarded the divisor.",
            "needsInput": false,
            "filesChanged": [
                { "path": " src/a.ts ", "status": "Added", "additions": 3, "deletions": 0, "evil": 1 },
                { "path": "b.ts", "previousPath": "old.ts", "status": "Exploded", "additions": -4, "deletions": 1.5 },
                { "status": "Added" },
                "nothing",
            ],
            "branchName": "oneuptime/fix-1",
            "pullRequestNumber": 12,
            "pullRequestUrl": "https://github.com/acme/app/pull/12",
            "openedPullRequest": true,
            "unknown": "dropped",
            "changes": {
                "isTruncated": false,
                "files": [
                    { "path": "src/a.ts", "status": "Added", "additions": 3, "deletions": 0, "patch": "@@ -0,0 +1 @@\n+x" },
                    { "path": "logo.png", "status": "Modified", "additions": 0, "deletions": 0, "patch": null },
                ],
            },
        })));
        let read = read.ok_or("the report was not read")?;
        assert!(!read.needs_input);
        assert_eq!(
            read.outcome,
            json!({
                "summary": "Guarded the divisor.",
                "filesChanged": [
                    { "path": "src/a.ts", "status": "Added", "additions": 3, "deletions": 0 },
                    { "path": "b.ts", "previousPath": "old.ts", "status": "Modified", "additions": 0, "deletions": 0 },
                ],
                "branchName": "oneuptime/fix-1",
                "pullRequestNumber": 12,
                "pullRequestUrl": "https://github.com/acme/app/pull/12",
                "openedPullRequest": true,
            })
        );
        assert_eq!(
            read.changes,
            Some(json!({
                "files": [
                    { "path": "src/a.ts", "status": "Added", "additions": 3, "deletions": 0, "patch": "@@ -0,0 +1 @@\n+x" },
                    { "path": "logo.png", "status": "Modified", "additions": 0, "deletions": 0, "patch": null },
                ],
                "isTruncated": false,
            }))
        );
        Ok(())
    }

    #[test]
    fn what_is_no_report_is_none_and_what_is_no_address_is_left_out() {
        for raw in [
            None,
            Some(json!(null)),
            Some(json!("text")),
            Some(json!([])),
        ] {
            assert_eq!(read_code_task_outcome(raw.as_ref()), None);
        }
        let read = read_code_task_outcome(Some(&json!({
            "pullRequestUrl": "javascript:alert(1)",
            "pullRequestNumber": 0,
            "needsInput": "yes",
        })));
        assert_eq!(
            read,
            Some(CodeTaskOutcomeRead {
                outcome: json!({ "summary": "", "filesChanged": [] }),
                changes: None,
                needs_input: false,
            })
        );
    }

    #[test]
    fn every_text_is_held_to_a_length() -> TestResult {
        let file =
            |name: String| json!({ "path": name, "status": "Added", "patch": "x".repeat(30_000) });
        let files: Vec<Value> = (0..150).map(|n| file(format!("f{n}"))).collect();
        let read = read_code_task_outcome(Some(&json!({
            "summary": "é".repeat(MAX_OUTCOME_SUMMARY_LENGTH + 1),
            "changes": { "files": files },
        })));
        let read = read.ok_or("the report was not read")?;
        let summary = read.outcome["summary"].as_str().unwrap_or_default();
        assert!(summary.ends_with("é\n… (truncated)"));
        let changes = read.changes.unwrap_or_default();
        assert_eq!(changes["isTruncated"], json!(true));
        let kept = changes["files"].as_array().cloned().unwrap_or_default();
        assert_eq!(kept.len(), MAX_DIFF_FILES);
        assert_eq!(kept[0]["isPatchTruncated"], json!(true));
        let total: usize = kept
            .iter()
            .filter_map(|file| file["patch"].as_str())
            .map(str::len)
            .sum();
        assert_eq!(total, MAX_DIFF_LENGTH);
        Ok(())
    }
}
