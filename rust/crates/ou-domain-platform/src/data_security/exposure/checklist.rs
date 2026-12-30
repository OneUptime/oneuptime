//! The Close a Data Exposure playbook's checklist, and the exposure assessment's answers to it
//! (Node's `Types/DataSecurity/ExposureChecklist.ts` at `9d77202ce4e`, #10377).
//!
//! The playbook template adds four tasks to the case Data Security opens for an exposure: who
//! read the data, whether it is a breach to report, the secrets to rotate, and what to write when
//! the case closes. The assessment answers each - the reads, what the law may ask, the secrets to
//! rotate and the internal summary - and matches a case's tasks to its lines: by the task's key
//! (`SecurityCaseTask.responseStepKey`), else by its title as the template wrote it. A person who
//! renames a task unlinks it, and their checklist is still theirs to tick. Pure.

use ou_database_agent::js::js_trim;
use serde_json::{json, Map, Value};

/// A line of the checklist (`ExposureChecklistItem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChecklistItem {
    /// Who read the data while it was exposed.
    WhoReadIt,
    /// Whether it is a breach to report.
    MustReport,
    /// The secrets to rotate.
    RotateSecrets,
    /// What to write when the case closes.
    CloseTheCase,
}

/// `EXPOSURE_CHECKLIST_ITEMS`, in their order.
pub const CHECKLIST_ITEMS: [ChecklistItem; 4] = [
    ChecklistItem::WhoReadIt,
    ChecklistItem::MustReport,
    ChecklistItem::RotateSecrets,
    ChecklistItem::CloseTheCase,
];

/// `EXPOSURE_CHECKLIST_STEP_KEY_PREFIX`: a task made from the checklist may keep its line's key.
pub const STEP_KEY_PREFIX: &str = "exposure-checklist:";

impl ChecklistItem {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WhoReadIt => "who-read-it",
            Self::MustReport => "must-report",
            Self::RotateSecrets => "rotate-secrets",
            Self::CloseTheCase => "close-the-case",
        }
    }

    /// `DATA_EXPOSURE_CHECKLIST_TASKS`: the template's line, the English a task's title holds.
    pub const fn task(self) -> &'static str {
        match self {
            Self::WhoReadIt => "Find who read the data while it was exposed, from the store's access logs and its Who Can Reach It page",
            Self::MustReport => "Decide whether this is a breach you must report, to whom and by when",
            Self::RotateSecrets => "Rotate every secret and key the store held",
            Self::CloseTheCase => "Close the case with what was exposed, for how long, and to whom",
        }
    }

    /// `getExposureChecklistStepKey`.
    pub fn step_key(self) -> String {
        format!("{STEP_KEY_PREFIX}{}", self.as_str())
    }
}

/// A task of the case, as the checklist reads it (`ExposureChecklistTask`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChecklistTask {
    /// Its id.
    pub id: String,
    /// Its title.
    pub title: Option<String>,
    /// The playbook step it was made from.
    pub response_step_key: Option<String>,
    /// Whether it is done.
    pub is_done: Option<bool>,
}

/// `getExposureChecklistItemOfTask`: the line a case's task is, by its key, else by its title.
pub fn item_of_task(task: &ChecklistTask) -> Option<ChecklistItem> {
    let key = js_trim(task.response_step_key.as_deref().unwrap_or_default());
    if let Some(item) = CHECKLIST_ITEMS
        .into_iter()
        .find(|item| key == item.step_key())
    {
        return Some(item);
    }
    let title = js_trim(task.title.as_deref().unwrap_or_default()).to_lowercase();
    CHECKLIST_ITEMS
        .into_iter()
        .find(|item| title == item.task().to_lowercase())
}

/// A line of the checklist, and the case's task it matched, when the case has one
/// (`ExposureChecklistAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecklistAnswer {
    /// The line.
    pub item: ChecklistItem,
    /// The task, by its id, title and whether it is done.
    pub task: Option<(String, Option<String>, bool)>,
}

impl ChecklistAnswer {
    /// As the server answers it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::from_iter([("item".to_string(), json!(self.item.as_str()))]);
        if let Some((id, title, is_done)) = &self.task {
            out.insert("taskId".to_string(), json!(id));
            if let Some(title) = title.as_ref().filter(|title| !title.is_empty()) {
                out.insert("taskTitle".to_string(), json!(title));
            }
            out.insert("isDone".to_string(), json!(is_done));
        }
        Value::Object(out)
    }
}

/// `getExposureChecklistAnswers`: every line of the checklist, each with the first of the case's
/// tasks that is it.
pub fn checklist_answers(tasks: &[ChecklistTask]) -> Vec<ChecklistAnswer> {
    CHECKLIST_ITEMS
        .into_iter()
        .map(|item| ChecklistAnswer {
            item,
            task: tasks
                .iter()
                .find(|task| item_of_task(task) == Some(item))
                .map(|task| {
                    (
                        task.id.clone(),
                        task.title.clone(),
                        task.is_done == Some(true),
                    )
                }),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, title: &str, key: Option<&str>, is_done: Option<bool>) -> ChecklistTask {
        ChecklistTask {
            id: id.to_string(),
            title: Some(title.to_string()),
            response_step_key: key.map(str::to_string),
            is_done,
        }
    }

    #[test]
    fn a_task_is_its_line_by_its_key_else_by_the_template_s_title() {
        assert_eq!(
            item_of_task(&task(
                "t1",
                "Renamed",
                Some(" exposure-checklist:rotate-secrets "),
                None
            )),
            Some(ChecklistItem::RotateSecrets)
        );
        assert_eq!(
            item_of_task(&task(
                "t2",
                "  decide whether this is a breach you must report, to whom and by when ",
                None,
                None
            )),
            Some(ChecklistItem::MustReport)
        );
        assert_eq!(
            item_of_task(&task("t3", "Call the vendor", None, None)),
            None
        );
        assert_eq!(
            item_of_task(&task(
                "t4",
                "Call the vendor",
                Some("exposure-checklist:other"),
                None
            )),
            None
        );
    }

    #[test]
    fn every_line_is_answered_with_the_first_task_that_is_it() {
        let tasks = vec![
            task("t1", ChecklistItem::CloseTheCase.task(), None, Some(true)),
            task("t2", "", Some("exposure-checklist:close-the-case"), None),
            task(
                "t3",
                "Rotate",
                Some("exposure-checklist:rotate-secrets"),
                None,
            ),
        ];
        let answers: Vec<Value> = checklist_answers(&tasks)
            .iter()
            .map(ChecklistAnswer::to_json)
            .collect();
        assert_eq!(
            answers,
            vec![
                json!({ "item": "who-read-it" }),
                json!({ "item": "must-report" }),
                json!({ "item": "rotate-secrets", "taskId": "t3", "taskTitle": "Rotate", "isDone": false }),
                json!({ "item": "close-the-case", "taskId": "t1",
                        "taskTitle": "Close the case with what was exposed, for how long, and to whom",
                        "isDone": true }),
            ]
        );
    }
}
