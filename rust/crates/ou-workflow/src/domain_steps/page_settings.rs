//! How a page step's settings are read (`Types/Workflow/Components/OnCallPageSettings`, and the
//! Page step's `getSetupProblem` and `getRequest`): who to page, and what about.
//!
//! They are judged as they are saved: a step that was never set up is a mistake in the workflow,
//! and stops the run. They are then read as they are once the values of earlier steps are in
//! them. One of those that came out empty, or names nobody, is no mistake in the workflow: the
//! step takes its Error output and says why.

use std::collections::BTreeSet;

use ou_markdown::fit_text_to_length;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{OnCallPageAbout, OnCallPageAs, PageTargetKind};
use crate::builder::rules::holds_template_expression;
use crate::js;

/// What observers are for, said where a page about something new names them.
pub(super) const OBSERVERS_NEED_A_RECORD: &str = "Observers are kept informed about an incident or an alert that is already there, while somebody else responds. To page about something new, page responders.";

/// The most an alert's title holds (`ColumnLength.LongText`).
const MAX_ALERT_TITLE_LENGTH: usize = 500;
/// The most of an entry, or of a setting's value, that is quoted back.
const MAX_QUOTED_LENGTH: usize = 80;
/// The most entries that are quoted back; the rest are counted.
pub(crate) const MAX_QUOTED_ENTRIES: usize = 3;

/// What a page is about, as Page About says it (`PageAbout`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageAbout {
    NewAlert,
    Incident,
    Alert,
}

/// Who a page names, or a record's owners, taken apart (`PageIdList`).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PageIdList {
    /// Record ids, each once, in the order they were named.
    pub(crate) ids: Vec<String>,
    /// Email addresses in lower case, each once.
    pub(crate) emails: Vec<String>,
    /// What is neither, as it was written, each once.
    pub(crate) unreadable: Vec<String>,
}

/// What a page step asks for (`PageStepRequest`).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct PageSettings {
    pub(super) targets: PageIdList,
    pub(super) about: OnCallPageAbout,
    pub(super) page_as: OnCallPageAs,
}

/// The who-to-page setting's name, as the step shows it.
fn target_name(target: PageTargetKind) -> &'static str {
    match target {
        PageTargetKind::Users => "Users",
        PageTargetKind::Teams => "Teams",
        PageTargetKind::OnCallSchedules => "On-Call Schedules",
        PageTargetKind::OnCallPolicies => "On-Call Policies",
    }
}

/// What is wrong with the step as it is saved, if anything (`getSetupProblem`).
pub(super) fn setup_problem(target: PageTargetKind, saved: &Map<String, Value>) -> Option<String> {
    if !has_value(saved.get(target.argument_id())) {
        return Some(format!(
            "{} is empty, so this step has nobody to page. Open the step and choose who to page.",
            target_name(target)
        ));
    }
    // What a value from an earlier step comes to is known when the step runs, and so is which
    // of the other settings goes with it.
    if holds_reference(saved.get("about")) {
        return None;
    }
    let Some(about) = read_about(saved.get("about")) else {
        return Some("Page About is set to something this step does not know. Open the step and choose what the page is about.".to_string());
    };
    if !holds_reference(saved.get("page-as")) {
        match read_page_as(saved.get("page-as")) {
            None => {
                return Some("Page As is set to something this step does not know. Open the step and choose Responders or Observers.".to_string());
            }
            Some(OnCallPageAs::Observers) if about == PageAbout::NewAlert => {
                return Some(format!(
                    "Page As is Observers, but the page is about a new alert. {OBSERVERS_NEED_A_RECORD}"
                ));
            }
            Some(_) => {}
        }
    }
    let (needed, problem) = match about {
        PageAbout::NewAlert => (
            "title",
            "Title is empty. A page about a new alert needs a title: open the step and write one.",
        ),
        PageAbout::Incident => (
            "incident-id",
            "Incident ID is empty. Open the step and choose the incident to page about.",
        ),
        PageAbout::Alert => (
            "alert-id",
            "Alert ID is empty. Open the step and choose the alert to page about.",
        ),
    };
    (!has_value(saved.get(needed))).then(|| problem.to_string())
}

/// The settings without a title or a message that came to nothing (`withoutUnresolvedText`).
///
/// A value that is not found is left as it was written, `{{...}}` and all. A page with that for
/// a title would wake somebody with it, so it is read as empty. Text another tool sent that only
/// looks like a reference is not what the setting held, and is kept.
pub(super) fn without_unresolved_text(
    args: &Map<String, Value>,
    saved: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut settled = args.clone();
    for setting in ["title", "message"] {
        let text = |settings: &Map<String, Value>| {
            settings
                .get(setting)
                .and_then(Value::as_str)
                .map(|text| js::js_trim(text).to_string())
        };
        let before = saved
            .filter(|saved| holds_reference(saved.get(setting)))
            .and_then(text);
        if before.is_some() && before == text(args) {
            settled.remove(setting);
        }
    }
    settled
}

/// Who to page and what about, or why nobody can be, in the settings' own names (`getRequest`).
pub(super) fn read_settings(
    target: PageTargetKind,
    args: &Map<String, Value>,
) -> Result<PageSettings, String> {
    // People can be named by the email address they sign in with.
    let targets = read_id_list(
        args.get(target.argument_id()),
        target == PageTargetKind::Users,
    );
    if targets.ids.is_empty() && targets.emails.is_empty() {
        return Err(match unreadable_note(target, &targets.unreadable) {
            Some(note) => format!("Nobody was paged. {note}"),
            None => format!(
                "Nobody was paged. {} came out empty when the step ran, so there was nobody to page.",
                target_name(target)
            ),
        });
    }
    Ok(PageSettings {
        targets,
        about: read_what_about(args)?,
        // A value from an earlier step that is neither choice pages responders.
        page_as: read_page_as(args.get("page-as")).unwrap_or(OnCallPageAs::Responders),
    })
}

/// What the page is about, from the settings that go with Page About (`getAbout`).
fn read_what_about(args: &Map<String, Value>) -> Result<OnCallPageAbout, String> {
    let record_id = |setting: &str, name: &str, record: &str| {
        read_record_id(args.get(setting)).ok_or_else(|| {
            format!(
                "Nobody was paged. {name} is {}, which is not the ID of one {record}.",
                quoted(args.get(setting))
            )
        })
    };
    match read_about(args.get("about")) {
        Some(PageAbout::Incident) => Ok(OnCallPageAbout::Incident {
            incident_id: record_id("incident-id", "Incident ID", "incident")?,
        }),
        Some(PageAbout::Alert) => Ok(OnCallPageAbout::Alert {
            alert_id: record_id("alert-id", "Alert ID", "alert")?,
        }),
        Some(PageAbout::NewAlert) => read_new_alert(args),
        None => Err(format!(
            "Nobody was paged. Page About is {}, which is not one of its choices.",
            quoted(args.get("about"))
        )),
    }
}

fn read_new_alert(args: &Map<String, Value>) -> Result<OnCallPageAbout, String> {
    let text = |setting: &str| js::js_trim(&js::to_text(args.get(setting))).to_string();
    let title = text("title");
    if title.is_empty() {
        return Err("Nobody was paged. Title came out empty when the step ran, and a page about a new alert needs a title.".to_string());
    }
    let severity = args
        .get("alert-severity")
        .filter(|value| has_value(Some(value)));
    let alert_severity = severity
        .map(|value| {
            read_record_id(Some(value)).ok_or_else(|| {
                format!(
                    "Nobody was paged. Severity is {}, which is not the ID of an alert severity.",
                    quoted(Some(value))
                )
            })
        })
        .transpose()?;
    Ok(OnCallPageAbout::NewAlert {
        // A longer title is cut, not refused.
        title: fit_text_to_length(&title, MAX_ALERT_TITLE_LENGTH, "…"),
        message: Some(text("message")).filter(|message| !message.is_empty()),
        alert_severity,
    })
}

/// What a who-to-page setting held that names nobody, as a sentence: why somebody its author
/// expected was not paged (`getUnreadableNote`).
pub(super) fn unreadable_note(target: PageTargetKind, unreadable: &[String]) -> Option<String> {
    if unreadable.is_empty() {
        return None;
    }
    Some(format!(
        "{} held {}, which {} not {}.",
        target_name(target),
        quoted_entries(unreadable, MAX_QUOTED_ENTRIES),
        if unreadable.len() == 1 { "is" } else { "are" },
        if target == PageTargetKind::Users {
            "an ID or an email address"
        } else {
            "an ID"
        }
    ))
}

/// The first `most` of `entries`, quoted, and how many more there are.
pub(crate) fn quoted_entries(entries: &[String], most: usize) -> String {
    let quoted = entries
        .iter()
        .take(most)
        .map(|entry| format!("\"{entry}\""));
    let mut said = quoted.collect::<Vec<_>>().join(", ");
    let more = entries.len().saturating_sub(most);
    if more > 0 {
        said.push_str(&format!(" and {more} more"));
    }
    said
}

/// A setting's value, quoted and cut short, for a sentence about it (`describeValue`).
fn quoted(value: Option<&Value>) -> String {
    let text = js::to_text(value);
    let text = js::js_trim(&text);
    if text.is_empty() {
        return "empty".to_string();
    }
    format!("\"{}\"", shortened(text))
}

fn shortened(text: &str) -> String {
    let shown = js::utf16_prefix(text, MAX_QUOTED_LENGTH);
    if shown.len() == text.len() {
        return shown.to_string();
    }
    format!("{shown}…")
}

/// Whether a setting holds anything at all, once spaces are set aside (`hasPageSettingValue`).
fn has_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !js::js_trim(text).is_empty(),
        Some(Value::Array(items)) => items.iter().any(|item| has_value(Some(item))),
        Some(_) => true,
    }
}

/// Whether a setting, as it is saved, takes its value from an earlier step or a variable
/// (`holdsPageSettingReference`).
fn holds_reference(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(items)) => items.iter().any(|item| holds_reference(Some(item))),
        other => holds_template_expression(other),
    }
}

/// A choice's stored value in lower case; nothing for a setting left empty, and none for one
/// that holds no text.
fn read_choice(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(text)) => Some(js::js_trim(text).to_lowercase()),
        Some(_) => None,
    }
}

/// `readPageAbout`: something new while it is empty.
fn read_about(value: Option<&Value>) -> Option<PageAbout> {
    match read_choice(value)?.as_str() {
        "" | "new-alert" => Some(PageAbout::NewAlert),
        "incident" => Some(PageAbout::Incident),
        "alert" => Some(PageAbout::Alert),
        _ => None,
    }
}

/// `readPageAs`: responders while it is empty.
fn read_page_as(value: Option<&Value>) -> Option<OnCallPageAs> {
    match read_choice(value)?.as_str() {
        "" | "responders" => Some(OnCallPageAs::Responders),
        "observers" => Some(OnCallPageAs::Observers),
        _ => None,
    }
}

/// The id of the one record a setting names; none when it names none, or several
/// (`readPageRecordId`).
fn read_record_id(value: Option<&Value>) -> Option<String> {
    let list = read_id_list(value, false);
    match list.ids.as_slice() {
        [id] if list.unreadable.is_empty() => Some(id.clone()),
        _ => None,
    }
}

/// A setting for whom to page, or for owners, as ids and email addresses, whatever shape its
/// entries arrived in: an id or an email address, several of them in one text, a list or a
/// record, also written as JSON text, and lists of any of those (`readPageIdList`).
pub(crate) fn read_id_list(value: Option<&Value>, allow_emails: bool) -> PageIdList {
    let mut reader = IdListReader {
        allow_emails,
        ..IdListReader::default()
    };
    if let Some(value) = value {
        reader.collect(value, 0);
    }
    reader.list
}

#[derive(Debug, Default)]
struct IdListReader {
    allow_emails: bool,
    list: PageIdList,
    seen: BTreeSet<String>,
}

impl IdListReader {
    fn collect(&mut self, entry: &Value, depth: usize) {
        // A list inside a list inside a list is nobody's list of people.
        if depth > 4 {
            return;
        }
        match entry {
            Value::Null => {}
            Value::Array(items) => {
                for item in items {
                    self.collect(item, depth + 1);
                }
            }
            Value::Object(record) => {
                // An id as the API writes one.
                if record.get("_type").and_then(Value::as_str) == Some("ObjectID") {
                    if let Some(id) = record.get("value").and_then(Value::as_str) {
                        return self.add(id);
                    }
                }
                let id = ["_id", "id"]
                    .into_iter()
                    .find_map(|key| record.get(key).filter(|id| !id.is_null()));
                match id {
                    Some(id) => self.collect(id, depth + 1),
                    None => self.add(&js::json_stringify(entry)),
                }
            }
            Value::String(text) => {
                let text = js::js_trim(text);
                // A list or a record written as JSON text.
                if text.starts_with(['[', '{']) {
                    if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                        return self.collect(&parsed, depth + 1);
                    }
                }
                for part in text.split(|c| js::is_js_whitespace(c) || c == ',' || c == ';') {
                    self.add(part);
                }
            }
            other => self.add(&js::value_to_string(other)),
        }
    }

    fn add(&mut self, text: &str) {
        let text = js::js_trim(text);
        if text.is_empty() {
            return;
        }
        if is_uuid(text) {
            if self.seen.insert(text.to_ascii_lowercase()) {
                self.list.ids.push(text.to_string());
            }
            return;
        }
        let (list, entry) = if self.allow_emails && looks_like_an_email(text) {
            (&mut self.list.emails, text.to_lowercase())
        } else {
            (&mut self.list.unreadable, shortened(text))
        };
        if self.seen.insert(entry.clone()) {
            list.push(entry);
        }
    }
}

/// `ObjectID.isValidUUID`: the hyphenated form alone, where [`Uuid`] reads others too.
fn is_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::try_parse(text).is_ok()
}

/// An email address, near enough to tell one from an id or a name: something, an `@` and a host
/// with a dot, no longer than mail allows (`EMAIL_SHAPE`).
fn looks_like_an_email(text: &str) -> bool {
    let is_part = |part: &str, longest: usize| {
        (1..=longest).contains(&js::utf16_len(part))
            && !part.contains(|c| js::is_js_whitespace(c) || matches!(c, '@' | ',' | ';'))
    };
    text.split_once('@').is_some_and(|(name, address)| {
        is_part(name, 64)
            && address
                .rmatch_indices('.')
                .any(|(dot, _)| is_part(&address[..dot], 253) && is_part(&address[dot + 1..], 63))
    })
}
