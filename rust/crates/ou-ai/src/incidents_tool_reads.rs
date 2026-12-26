//! The reads OneUptime AI answers from the incidents domain, as Node's toolbox read them, as the
//! person asking may see them:
//!
//! - `get_setup_health` (Node's `GetSetupHealthTool`): the project's Setup Health
//!   (`SetupHealthService.getForCaller`);
//! - `who_is_told` (Node's `WhoIsToldTool`): who a monitor's criteria tell when it goes down, and
//!   where that breaks (`WhoIsToldService.getForMonitor`), the monitor's "When this goes down".
//!
//! And how pages reach somebody, by On-Call Readiness, which `set_up_paging` tells the person
//! it pages.
//!
//! And what became of a test page that was sent from an answer of Ask AI
//! (`OnCallTestPageService.getResult`), which no tool asks for: Ask AI reads it as the test page
//! is recorded on its answer (`ask_ai::routes`), and with the conversation so far
//! (`ask_ai::test_page_notes`).
//!
//! The reading is `ou-domain-incidents`' (Setup Health's findings and the pages that fix them;
//! the monitor's whole chain); this crate does not depend on it, so the app installs it at boot
//! ([`install_incidents_tool_reader`]). A server that installed none says so and reads nothing.
//!
//! An investigation reads as OneUptime, for its project, as Node's did (its `toolProps`); Ask AI
//! reads as the person asking, so they are told only of what they may read.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::{DbError, InteractionProps};
use ou_notifications::paging_methods::Reach;
use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::setup_actions::words::{text as said, Sentence};

/// The project's Setup Health (`GET_SETUP_HEALTH_TOOL_NAME`).
pub const GET_SETUP_HEALTH: &str = "get_setup_health";

/// Who a monitor tells when it goes down.
pub const WHO_IS_TOLD: &str = "who_is_told";

/// What a server that reads none of these answers.
pub const NOT_READ_HERE: &str =
    "This server does not read Setup Health or who is told for OneUptime AI, so nothing was read.";

/// What a server that reads no test pages for Ask AI answers.
pub(crate) fn no_test_pages_read_here() -> DbError {
    let why = "This server does not read test pages for OneUptime AI.";
    DbError::ServiceUnavailable(why.to_string())
}

/// The page of the project's Setup Health (`SETUP_HEALTH_DASHBOARD_PATH`).
const SETUP_HEALTH_PAGE: &str = "/dashboard/:projectId/home/setup-health";

/// The monitor a read is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundMonitor {
    pub id: Uuid,
    pub name: String,
}

/// What one of these reads hands the model, and how many rows it is of (`rowCount`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncidentsToolRead {
    /// What the model is shown.
    pub text: String,
    /// How many rows it is of: findings, or a monitor's criteria.
    pub row_count: usize,
    /// The monitor `who_is_told` found, which a read for someone held to some monitors is held
    /// to (an investigation's evidence, read again for its viewer).
    pub found_monitor: Option<FoundMonitor>,
}

impl IncidentsToolRead {
    /// `data` as Node handed it to the model: `JSON.stringify(data, null, 1)`.
    pub fn json(data: &Value, row_count: usize) -> Self {
        Self {
            text: json_with_one_space(data),
            row_count,
            found_monitor: None,
        }
    }

    /// The tool's answer.
    pub fn into_outcome(self) -> ToolExecutionOutcome {
        let (source, page) = match self.found_monitor {
            Some(monitor) => (
                Sentence::of(
                    "Who is told when \"{{monitor}}\" goes down",
                    vec![("monitor", said(monitor.name))],
                ),
                json!({
                    "type": "MonitorView",
                    "params": { "monitorId": monitor.id.to_string() },
                }),
            ),
            None => (
                Sentence::plain("Setup Health"),
                json!({
                    "type": "DashboardPage",
                    "params": { "path": SETUP_HEALTH_PAGE, "title": "Setup Health" },
                }),
            ),
        };
        ToolExecutionOutcome {
            success: true,
            text: self.text,
            row_count: Some(self.row_count),
            error_message: None,
            details: Some(ReadDetails::of(source, Some(page))),
        }
    }
}

/// Node's `who_is_told` answer when it finds no monitor `named` names among those it may read
/// (`findMonitor`).
pub fn no_monitor_named(named: &str) -> String {
    format!(
        "No monitor named \"{named}\" in this project. Find it with query_monitors and pass its name or id."
    )
}

/// What reads the incidents domain for the toolbox.
#[async_trait]
pub trait IncidentsToolReader: Send + Sync + std::fmt::Debug {
    /// The project's Setup Health, as `props` may see it, with the findings the team dismissed
    /// when `include_dismissed` (`GetSetupHealthTool.execute`).
    async fn setup_health(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        include_dismissed: bool,
    ) -> Result<IncidentsToolRead, String>;

    /// Who the monitor `monitor` names - by its id, its name or its address - tells when it goes
    /// down, as `props` may see it (`WhoIsToldTool.execute`).
    async fn who_is_told(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        monitor: &str,
    ) -> Result<IncidentsToolRead, String>;

    /// How pages reach `user_id`, as On-Call Readiness says it; `None` for anybody who is no
    /// member of the project (`OnCallReadinessService.getReadinessForUser`).
    async fn reach_of(&self, project_id: Uuid, user_id: Uuid) -> Result<Option<Reach>, String>;

    /// What became of the test page whose run is `execution_log_id`, as it stands now, in the
    /// fields the Dashboard draws it from (`OnCallTestPageService.getResult`): only for a
    /// `props` that may read it, which is decided here for all who ask.
    async fn test_page_result(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _execution_log_id: Uuid,
    ) -> Result<Map<String, Value>, DbError> {
        Err(no_test_pages_read_here())
    }
}

static READER: OnceLock<Arc<dyn IncidentsToolReader>> = OnceLock::new();

/// Installs the server's reader (once, at boot): `false` when one already was.
pub fn install_incidents_tool_reader(reader: Arc<dyn IncidentsToolReader>) -> bool {
    READER.set(reader).is_ok()
}

/// The server's reader, when it installed one.
pub fn installed_incidents_tool_reader() -> Option<Arc<dyn IncidentsToolReader>> {
    READER.get().cloned()
}

/// Whether `tool_name` is one of these reads.
pub fn is_incidents_tool_read(tool_name: &str) -> bool {
    matches!(tool_name, GET_SETUP_HEALTH | WHO_IS_TOLD)
}

/// OneUptime reading `project_id` for one of its runs (Node's `toolProps`).
pub fn props_of_oneuptime(project_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    props
}

/// `value` as `JSON.stringify(value, null, 1)` writes it.
fn json_with_one_space(value: &Value) -> String {
    let mut written = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut written, formatter);
    match value.serialize(&mut serializer) {
        Ok(()) => String::from_utf8(written).unwrap_or_else(|_| value.to_string()),
        Err(_) => value.to_string(),
    }
}

/// `ToolArgs.getBoolean`: `true`, or the text `"true"`.
fn boolean_argument(args: &Value, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text == "true",
        _ => false,
    }
}

/// Runs `tool_name` for `project_id` as `props` through `reader` (the installed one when none
/// is given), or `None` when it is not one of these reads.
pub async fn run(
    reader: Option<Arc<dyn IncidentsToolReader>>,
    project_id: Uuid,
    props: &InteractionProps,
    tool_name: &str,
    args: &Value,
) -> Option<Result<ToolExecutionOutcome, String>> {
    read(reader, project_id, props, tool_name, args)
        .await
        .map(|read| read.map(IncidentsToolRead::into_outcome))
}

/// What `tool_name` reads for `project_id` as `props` through `reader` (the installed one when
/// none is given), or `None` when it is not one of these reads.
pub async fn read(
    reader: Option<Arc<dyn IncidentsToolReader>>,
    project_id: Uuid,
    props: &InteractionProps,
    tool_name: &str,
    args: &Value,
) -> Option<Result<IncidentsToolRead, String>> {
    if !is_incidents_tool_read(tool_name) {
        return None;
    }
    let Some(reader) = reader.or_else(installed_incidents_tool_reader) else {
        return Some(Err(NOT_READ_HERE.to_string()));
    };
    Some(if tool_name == WHO_IS_TOLD {
        reader
            .who_is_told(project_id, props, monitor_argument(args))
            .await
    } else {
        reader
            .setup_health(
                project_id,
                props,
                boolean_argument(args, "includeDismissed"),
            )
            .await
    })
}

/// The monitor `who_is_told` is asked about (`ToolArgs.getString`: trimmed, and nothing when
/// empty).
pub fn monitor_argument(args: &Value) -> &str {
    args.get("monitor")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_read_says_what_it_is_about_and_opens_its_page() {
        let read = |found_monitor| IncidentsToolRead {
            text: "It tells Ana.".to_owned(),
            row_count: 1,
            found_monitor,
        };
        let details = |read: IncidentsToolRead| read.into_outcome().details.unwrap_or_default();
        let id = Uuid::new_v4();
        let of_a_monitor = details(read(Some(FoundMonitor {
            id,
            name: "Checkout".to_owned(),
        })));
        assert_eq!(
            of_a_monitor.label,
            "Who is told when \"Checkout\" goes down"
        );
        assert_eq!(
            of_a_monitor.words,
            Some(json!({
                "template": "Who is told when \"{{monitor}}\" goes down",
                "values": { "monitor": "Checkout" },
            }))
        );
        assert_eq!(
            of_a_monitor.target,
            Some(json!({ "type": "MonitorView", "params": { "monitorId": id.to_string() } }))
        );
        let of_the_project = details(read(None));
        assert_eq!(of_the_project.label, "Setup Health");
        // The page is one of the Dashboard's.
        let pages = include_str!("../data/dashboard_pages.json");
        assert!(pages.contains(&format!("\"path\": \"{SETUP_HEALTH_PAGE}\"")));
        assert_eq!(
            of_the_project.target.unwrap_or_default()["params"]["path"],
            SETUP_HEALTH_PAGE
        );
    }

    #[test]
    fn the_answer_is_written_as_node_wrote_it() {
        assert_eq!(
            json_with_one_space(&json!({ "counts": { "worthFixing": 1 }, "findings": [] })),
            "{\n \"counts\": {\n  \"worthFixing\": 1\n },\n \"findings\": []\n}"
        );
    }

    #[test]
    fn a_flag_is_read_as_node_read_it() {
        assert!(boolean_argument(&json!({ "x": true }), "x"));
        assert!(boolean_argument(&json!({ "x": "true" }), "x"));
        assert!(!boolean_argument(&json!({ "x": "TRUE" }), "x"));
        assert!(!boolean_argument(&json!({}), "x"));
    }
}
