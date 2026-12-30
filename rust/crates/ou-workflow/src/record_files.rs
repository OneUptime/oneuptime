//! The steps that hand a workflow the files of a record, to send in an email: Get Files From
//! Markdown, the pictures the record's Markdown shows (`GetFilesFromMarkdown`, #11256), and Get
//! Attachments From Record, the files the record holds (`GetAttachmentsFromRecord`, #11477).
//!
//! The record is read as the run's caller: one a Find One step could not read, such as a private
//! incident or one of a table the workflow's role may not read, is not read here either.
//!
//! - Record Type that names no kind of record the step reads, or an empty Record ID: the step
//!   cannot work as it is set up, and the run stops with the reason.
//! - A Record ID that is not an ID, or a record the workflow cannot read: Error, with the reason.
//! - Otherwise Success: the files are in Files, and those that are not handed out in Left Out,
//!   where the run's log names each of them with the reason too.

use ou_config::js_json::{JsObject, JsValue};
use ou_db_pg::{can_show_markdown_files, find_table};
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::base_model::ERROR_RUNNING_COMPONENT;
use crate::builder::template_syntax::find_template_placeholders;
use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::js::{js_trim, utf16_len};
use crate::record_attachments::can_hold_attachments;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

/// The most characters of a value that is not an ID a message repeats.
const QUOTED_ID_MAX_LENGTH: usize = 80;

/// The kinds of record a step reads, and its words for them.
struct RecordKinds {
    /// Whether the records of a table can have the files the step hands out.
    can_have_files: fn(&PgTableDescriptor) -> bool,
    /// Which kind of record to pick.
    with_the_files: &'static str,
    /// What the records of another kind are not.
    with_files: &'static str,
}

const SHOWING_IMAGES: RecordKinds = RecordKinds {
    can_have_files: can_show_markdown_files,
    with_the_files: "whose Markdown shows the images",
    with_files: "whose Markdown can show images",
};

const HOLDING_FILES: RecordKinds = RecordKinds {
    can_have_files: can_hold_attachments,
    with_the_files: "that holds the files",
    with_files: "that holds files",
};

impl RecordKinds {
    /// The table the step's Record Type names: one of these kinds that a workflow reads at all.
    fn table_of(
        &self,
        args: &Map<String, Value>,
    ) -> Result<&'static PgTableDescriptor, WorkflowError> {
        let named = args.get("recordType").and_then(Value::as_str);
        let named = js_trim(named.unwrap_or_default());
        if named.is_empty() {
            return Err(WorkflowError::BadData(format!(
                "Record Type is empty. Pick the kind of record {}.",
                self.with_the_files
            )));
        }
        find_table(named)
            .filter(|table| table.workflow_read && (self.can_have_files)(table))
            .ok_or_else(|| {
                WorkflowError::BadData(format!(
                    "Record Type \"{named}\" is not a kind of record {}. Pick one from the list.",
                    self.with_files
                ))
            })
    }
}

/// What a record of `table` is called.
fn name_of(table: &PgTableDescriptor) -> &'static str {
    match table.singular_name {
        "" => "record",
        name => name,
    }
}

/// The record the step's Record ID names, or why the value this run brought names none. An empty
/// one is an error of the step's set-up.
fn record_id_of(
    args: &Map<String, Value>,
    table: &PgTableDescriptor,
) -> Result<Result<Uuid, String>, WorkflowError> {
    let name = name_of(table);
    let value = args.get("recordId").unwrap_or(&Value::Null);
    // A whole record, or an ID as another step hands it on, names a record as well.
    let id = value.get("_id").or_else(|| value.get("value"));
    let text = js_trim(id.unwrap_or(value).as_str().unwrap_or_default());
    if value.is_null() || (value.is_string() && text.is_empty()) {
        return Err(WorkflowError::BadData(format!(
            "Record ID is empty. Pick the ID of the {name} with {{ }}, or paste one."
        )));
    }
    if let Ok(id) = Uuid::parse_str(text) {
        return Ok(Ok(id));
    }
    if !find_template_placeholders(text).is_empty() {
        return Ok(Err(format!(
            "Record ID is still {text}: nothing filled it in when this step ran. Check that the step it names ran before this one, and gives back an ID of the {name}."
        )));
    }
    let shown = match utf16_len(text) {
        1..=QUOTED_ID_MAX_LENGTH => format!(" \"{text}\""),
        _ => String::new(),
    };
    Ok(Err(format!(
        "Record ID{shown} is not an ID. Pick the ID of the {name} with {{ }}, or paste one."
    )))
}

/// The step's Error output, for `reason`.
fn not_read(reason: String) -> ComponentRunOutcome {
    ComponentRunOutcome {
        execute_port_reason: Some(reason.clone()),
        ..ComponentRunOutcome::ok("error", json!({ "error": reason }))
    }
}

/// The Error output for a read that failed, which the log tells as it does a failed record step.
fn read_failed(error: &WorkflowError, logs: &mut StepLog) -> ComponentRunOutcome {
    let reason = error.to_string();
    logs.extend([ERROR_RUNNING_COMPONENT.to_string(), reason.clone()]);
    not_read(reason)
}

/// The step's Success output: `count` files, and those left out, each with what it says of itself
/// in the order the guide lists it.
fn handed_out(
    files: &impl Serialize,
    count: usize,
    left_out: &impl Serialize,
) -> Result<ComponentRunOutcome, WorkflowError> {
    fn in_order(files: &impl Serialize) -> Result<JsValue, WorkflowError> {
        serde_json::to_string(files)
            .and_then(|text| serde_json::from_str(&text))
            .map_err(|error| WorkflowError::Internal(error.to_string()))
    }
    let values = JsObject::from([
        ("files", in_order(files)?),
        ("count", JsValue::from(json!(count))),
        ("leftOut", in_order(left_out)?),
    ]);
    Ok(ComponentRunOutcome::ok("success", JsValue::Object(values)))
}

/// A file's name in quotes, when it is known and is one.
fn quoted(name: Option<&String>) -> Option<String> {
    let name = name.filter(|name| !name.is_empty());
    name.map(|name| format!("\"{name}\""))
}

/// Runs Get Files From Markdown.
pub(crate) async fn run_get_files_from_markdown(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let table = SHOWING_IMAGES.table_of(args)?;
    let record_id = match record_id_of(args, table)? {
        Ok(id) => id,
        Err(reason) => {
            ctx.logs.push(reason.clone());
            return Ok(not_read(reason));
        }
    };
    let store = &ctx.model_store;
    let read = store.markdown_files(table, ctx.principal, record_id).await;
    let found = match read {
        Ok(found) => found,
        Err(error) => return Ok(read_failed(&error, ctx.logs)),
    };
    let name = name_of(table);
    ctx.logs.push(match found.files.len() {
        1 => format!("Found 1 image in the {name}'s Markdown."),
        count => format!("Found {count} images in the {name}'s Markdown."),
    });
    for file in &found.left_out {
        let shown = quoted(file.name.as_ref())
            .or_else(|| file.urls.first().cloned())
            .unwrap_or_else(|| "a file".to_string());
        ctx.logs.push(format!("Left out {shown}: {}", file.message));
    }
    handed_out(&found.files, found.files.len(), &found.left_out)
}

/// Runs Get Attachments From Record.
pub(crate) async fn run_get_attachments_from_record(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let table = HOLDING_FILES.table_of(args)?;
    let record_id = match record_id_of(args, table)? {
        Ok(id) => id,
        Err(reason) => {
            ctx.logs.push(reason.clone());
            return Ok(not_read(reason));
        }
    };
    let store = &ctx.model_store;
    let read = store.attachments(table, ctx.principal, record_id).await;
    let found = match read {
        Ok(found) => found,
        Err(error) => return Ok(read_failed(&error, ctx.logs)),
    };
    let name = name_of(table);
    ctx.logs.push(match found.files.len() {
        1 => format!("Found 1 file the {name} holds."),
        count => format!("Found {count} files the {name} holds."),
    });
    for file in &found.left_out {
        let field = file.fields.first().map_or("the record", String::as_str);
        let shown = quoted(file.name.as_ref()).unwrap_or_else(|| format!("a file of {field}"));
        ctx.logs.push(format!("Left out {shown}: {}", file.message));
    }
    handed_out(&found.files, found.files.len(), &found.left_out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record_attachments::{RecordAttachment, RecordAttachments};
    use crate::test_step_context::StepHarness;
    use ou_base_api::{
        MarkdownFile, MarkdownFileLeftOutReason, MarkdownFileReference, MarkdownFiles,
    };
    use ou_config::js_json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Runs Get Files From Markdown, then Get Attachments From Record, with these settings.
    async fn run_both(
        harness: &mut StepHarness,
        record_type: Value,
        record_id: Value,
    ) -> [Result<ComponentRunOutcome, String>; 2] {
        let args = Map::from_iter([
            ("recordType".to_string(), record_type),
            ("recordId".to_string(), record_id),
        ]);
        let shown = run_get_files_from_markdown(&args, &mut harness.context()).await;
        let held = run_get_attachments_from_record(&args, &mut harness.context()).await;
        [shown, held].map(|outcome| outcome.map_err(|error| error.to_string()))
    }

    /// The kinds of record Node's steps take, among them kinds with custom fields alone.
    #[test]
    fn a_step_reads_the_kinds_of_record_that_can_have_its_files() {
        const SHOWN: &str = "Alert AlertEpisode AlertEpisodeFeed AlertEpisodeInternalNote AlertEpisodeStateTimeline AlertFeed AlertInternalNote AlertNoteTemplate AlertStateTimeline DataAsset DataPipeline Form Incident IncidentEpisode IncidentEpisodeFeed IncidentEpisodeInternalNote IncidentEpisodePublicNote IncidentEpisodeStateTimeline IncidentFeed IncidentInternalNote IncidentNoteTemplate IncidentPostmortemActionItem IncidentPostmortemTemplate IncidentPublicNote IncidentSlaRule IncidentStateTimeline IncidentTemplate Monitor MonitorFeed MonitorStatusTimeline MonitorTemplate OnCallDutyPolicy OnCallDutyPolicyFeed ScheduledMaintenance ScheduledMaintenanceFeed ScheduledMaintenanceInternalNote ScheduledMaintenanceNoteTemplate ScheduledMaintenancePublicNote ScheduledMaintenanceTemplate SecurityCase SecurityCaseNote Service ServiceLevelObjectiveBurnRateRule ServiceLevelObjectiveErrorBudgetPolicyTier StatusPage StatusPageAnnouncement StatusPageAnnouncementTemplate StatusPageGroup StatusPageResource StatusPageSubscriber Team";
        const HELD: &str = "Alert AlertEpisodeInternalNote AlertInternalNote Incident IncidentEpisodeInternalNote IncidentEpisodePublicNote IncidentInternalNote IncidentPublicNote IncidentTemplate Monitor MonitorTemplate OnCallDutyPolicy ScheduledMaintenance ScheduledMaintenanceInternalNote ScheduledMaintenancePublicNote ScheduledMaintenanceTemplate SecurityCase Service StatusPage StatusPageAnnouncement Team";
        for (kinds, tables) in [(&SHOWING_IMAGES, SHOWN), (&HOLDING_FILES, HELD)] {
            let table_of = |name: &str| {
                let args = Map::from_iter([("recordType".to_string(), json!(name))]);
                kinds.table_of(&args).map(|table| table.table_name)
            };
            for name in tables.split(' ') {
                assert_eq!(table_of(name).ok(), Some(name), "{}", kinds.with_files);
            }
            // Kinds without such files, one no workflow reads, and none at all.
            for name in ["Label", "File", "WorkflowLog", "Incidents"] {
                assert!(table_of(name).is_err(), "{name} {}", kinds.with_files);
            }
        }
    }

    /// Settings with which the step cannot work stop the run, in the step's own words.
    #[tokio::test]
    async fn settings_that_name_no_record_stop_the_run() {
        let mut harness = StepHarness::new();
        let id = json!(Uuid::new_v4());
        let no_id = "Record ID is empty. Pick the ID of the Incident with { }, or paste one.";
        for (record_type, record_id, shown, held) in [
            (
                json!(" "),
                id.clone(),
                "Record Type is empty. Pick the kind of record whose Markdown shows the images.",
                "Record Type is empty. Pick the kind of record that holds the files.",
            ),
            (
                json!("Label"),
                id,
                "Record Type \"Label\" is not a kind of record whose Markdown can show images. Pick one from the list.",
                "Record Type \"Label\" is not a kind of record that holds files. Pick one from the list.",
            ),
            (json!("Incident"), json!(" "), no_id, no_id),
            (json!("Incident"), Value::Null, no_id, no_id),
        ] {
            let said = run_both(&mut harness, record_type, record_id).await;
            let said = said.map(|outcome| outcome.err().unwrap_or_default());
            assert_eq!(said, [shown, held]);
        }
    }

    /// A value from another step that is no ID takes Error, and the log says why.
    #[tokio::test]
    async fn a_value_that_is_no_id_takes_error_with_the_reason() -> TestResult {
        let unfilled = "{{local.components.find-1.returnValues.model._id}}";
        let still = format!("Record ID is still {unfilled}: nothing filled it in when this step ran. Check that the step it names ran before this one, and gives back an ID of the Alert.");
        let not_an_id = |shown: &str| {
            format!(
                "Record ID{shown} is not an ID. Pick the ID of the Alert with {{ }}, or paste one."
            )
        };
        for (value, reason) in [
            (json!(unfilled), still),
            (json!(" OPS-7 "), not_an_id(" \"OPS-7\"")),
            (
                json!("x".repeat(80)),
                not_an_id(&format!(" \"{}\"", "x".repeat(80))),
            ),
            (json!("x".repeat(81)), not_an_id("")),
            (json!(7), not_an_id("")),
            (json!({ "title": "Down" }), not_an_id("")),
        ] {
            let mut harness = StepHarness::new();
            for outcome in run_both(&mut harness, json!("Alert"), value).await {
                let outcome = outcome?;
                assert_eq!(outcome.execute_port, "error");
                assert_eq!(outcome.execute_port_reason.as_ref(), Some(&reason));
                assert_eq!(outcome.return_values, json!({ "error": reason }));
            }
            assert_eq!(harness.logs.to_vec(), [reason.clone(), reason]);
        }
        Ok(())
    }

    /// A record that cannot be read takes Error too, in the log's words for a step that failed.
    #[tokio::test]
    async fn a_record_that_is_not_there_takes_error() -> TestResult {
        let mut harness = StepHarness::new();
        for outcome in run_both(&mut harness, json!("Alert"), json!(Uuid::new_v4())).await {
            let outcome = outcome?;
            assert_eq!(outcome.execute_port, "error");
            assert_eq!(
                outcome.return_values,
                json!({ "error": "Alert not found." })
            );
        }
        let said = [ERROR_RUNNING_COMPONENT, "Alert not found."];
        assert_eq!(harness.logs.to_vec(), [said, said].concat());
        Ok(())
    }

    /// Each file with what the guide lists of it, in its order, and one line in the log for each
    /// that is left out, by whatever is known of it.
    #[tokio::test]
    async fn the_files_are_handed_on_and_those_left_out_are_told() -> TestResult {
        let mut harness = StepHarness::new();
        let id = Uuid::new_v4();
        let left_out = |name: Option<&str>, urls: &[&str]| {
            let shown = MarkdownFileReference {
                token: String::new(),
                urls: urls.iter().map(ToString::to_string).collect(),
                fields: vec!["description".to_string()],
            };
            shown.left_out(MarkdownFileLeftOutReason::TooMany, name)
        };
        let shown = MarkdownFiles {
            files: vec![MarkdownFile {
                name: "errors.png".to_string(),
                mime_type: "image/png".to_string(),
                size_in_bytes: 3,
                base64: "AAAA".to_string(),
                content_id: "image-1".to_string(),
                urls: vec!["/file/1".to_string()],
                fields: vec!["description".to_string()],
            }],
            left_out: vec![
                left_out(Some("plan.png"), &["/file/2"]),
                left_out(None, &["/file/3", "/file/4"]),
                left_out(None, &[]),
            ],
        };
        harness.models.seed_markdown_files(id, shown);
        let file = |name: &str| RecordAttachment {
            name: name.to_string(),
            mime_type: "text/plain".to_string(),
            size_in_bytes: 3,
            base64: "AAAA".to_string(),
            content_id: "attachment-1".to_string(),
            fields: vec!["Evidence".to_string()],
        };
        let held = RecordAttachments {
            files: vec![file("a.txt"), file("b.txt")],
            left_out: Vec::new(),
        };
        harness.models.seed_attachments(id, held);

        // A whole record names itself, as an ID of its own kind does.
        let [shown, _] = run_both(&mut harness, json!("Alert"), json!({ "_id": id })).await;
        let many =
            "The record shows more than 20 files. Only the first 20 pictures are handed out.";
        let entry = |name: &str, urls: &str| {
            format!(
                r#"{{"name":{name},"urls":[{urls}],"fields":["description"],"reason":"TooMany","message":"{many}"}}"#
            )
        };
        assert_eq!(
            js_json::stringify(&shown?.return_values),
            format!(
                r#"{{"files":[{{"name":"errors.png","mimeType":"image/png","sizeInBytes":3,"base64":"AAAA","contentId":"image-1","urls":["/file/1"],"fields":["description"]}}],"count":1,"leftOut":[{},{},{}]}}"#,
                entry(r#""plan.png""#, r#""/file/2""#),
                entry("null", r#""/file/3","/file/4""#),
                entry("null", ""),
            )
        );
        assert_eq!(
            harness.logs.to_vec(),
            [
                "Found 1 image in the Alert's Markdown.",
                &format!("Left out \"plan.png\": {many}"),
                &format!("Left out /file/3: {many}"),
                &format!("Left out a file: {many}"),
                "Found 2 files the Alert holds.",
            ]
        );

        let id = json!({ "_type": "ObjectID", "value": id });
        let [_, held] = run_both(&mut harness, json!("Alert"), id).await;
        let held = held?;
        assert_eq!(held.execute_port, "success");
        let told = |name: &str| {
            format!(
                r#"{{"name":"{name}","mimeType":"text/plain","sizeInBytes":3,"base64":"AAAA","contentId":"attachment-1","fields":["Evidence"]}}"#
            )
        };
        assert_eq!(
            js_json::stringify(&held.return_values),
            format!(
                r#"{{"files":[{},{}],"count":2,"leftOut":[]}}"#,
                told("a.txt"),
                told("b.txt")
            )
        );
        Ok(())
    }
}
