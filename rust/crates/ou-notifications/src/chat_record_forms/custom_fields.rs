//! Edit Custom Fields of an incident (Node's `WorkspaceIncidentCustomFields`).
//!
//! The form asks for each field the project gives its incidents, filled in with what the incident
//! holds. Left out are fields copied from the incident's monitor, which would only be copied over
//! again; files, which a form in a chat does not take; and what it has no room for or could not
//! show whole.
//!
//! Only what was changed in the form is written. A field is sent under a name that also tells what
//! it opened with, so one that nobody touched keeps what somebody else saved in the meantime.

use std::collections::HashSet;
use std::ops::Range;

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use ou_config::js;
use ou_markdown::{fit_text_to_length, FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::custom_fields::dates::{calendar_day, moment};
use ou_model_hooks::custom_fields::dropdown_options;
use ou_model_hooks::edit_entries::value_text;
use ou_model_hooks::wave4_defaults_and_checks::{
    validate_custom_field_values, CustomFieldDefinition,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    bold_names, picks_of, problem, row_of, said, unreadable, Asks, FormAbout, FormChoice,
    FormField, FormProblem, FormProblems, FormSent, FormView,
};
use crate::chat_answers::{ChatAnswer, PressedRecord};
use crate::chat_members::{
    assert_may_update, find_as_member, update_as_member, write_refusal, ChatRefusal,
};
use crate::chat_pages::join_names;
use crate::chat_reader::{id_of, text_of, Row};

const COLUMN: &str = "customFields";

/// What the name a field is sent under starts with.
const PREFIX: &str = "customField_";

/// The most fields a form asks for: Slack's holds 100 blocks, and a card less.
const MAX_FIELDS: usize = 40;

/// The longest text a form takes: a longer one would come back cut.
const MAX_TEXT: usize = 3_000;

/// The longest option a list shows.
const MAX_OPTION: usize = 75;

/// The most fields of a project that are read.
const MAX_ROWS: u32 = 10_000;

/// The moments a picker can open with, in seconds: Slack's takes ten digits, from September 2001 on.
const PICKER_SECONDS: Range<i64> = 1_000_000_000..10_000_000_000;

const YES: &str = "true";
const NO: &str = "false";

/// A custom field of the project's incidents.
struct Definition {
    id: Uuid,
    description: String,
    /// Whether it copies a field of the incident's monitor.
    is_copy: bool,
    /// Its name, and what its values are held to.
    rules: CustomFieldDefinition,
}

impl Definition {
    fn of(row: &Row) -> Option<Self> {
        let text = |column| text_of(row, column).map(str::to_owned);
        Some(Self {
            id: id_of(row)?,
            description: text("description").unwrap_or_default(),
            is_copy: text_of(row, "mapFromResourceType") == Some("Monitor")
                && text_of(row, "mapFromCustomFieldName").is_some(),
            rules: CustomFieldDefinition {
                // As it is written: its values are kept under it.
                name: row.get("name")?.as_str()?.to_owned(),
                custom_field_type: text("customFieldType"),
                dropdown_options: text("dropdownOptions"),
            },
        })
    }
}

/// How a field is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Line,
    Lines,
    Number,
    YesNo,
    One,
    Several,
    Day,
    Moment,
}

impl Kind {
    /// How a field of this type is asked for; none for one that holds files.
    fn of_type(field_type: Option<&str>) -> Option<Self> {
        Some(match field_type {
            Some("File" | "MultipleFiles") => return None,
            Some("LongText" | "Markdown") => Self::Lines,
            Some("Number") => Self::Number,
            Some("Boolean") => Self::YesNo,
            Some("Dropdown") => Self::One,
            Some("MultiSelectDropdown") => Self::Several,
            Some("Date") => Self::Day,
            Some("DateTime") => Self::Moment,
            _ => Self::Line,
        })
    }

    /// What `value` says, written in one way: two values that say the same are equal. None for one
    /// that a field asked for like this cannot show.
    fn plain(self, value: &Value) -> Option<String> {
        if is_blank(value) {
            return Some(String::new());
        }
        match self {
            Self::Line => Some(js::trim(&value_text(value)).to_owned()),
            Self::Lines => {
                let text = value_text(value).replace("\r\n", "\n").replace('\r', "\n");
                Some(js::trim(&text).to_owned())
            }
            Self::Number => {
                number_of(value).map(|number| js::value_to_string(&js::json_number(number)))
            }
            Self::YesNo => yes_or_no(value).map(|yes| yes.to_string()),
            Self::One => match texts_of(value).as_slice() {
                [text] => Some(text.clone()),
                _ => None,
            },
            Self::Several => {
                let mut texts = texts_of(value);
                texts.sort();
                Some(json!(texts).to_string())
            }
            Self::Day => calendar_day(value).filter(|day| is_day(day)),
            // A form shows no seconds.
            Self::Moment => moment_of(value)
                .filter(|at| PICKER_SECONDS.contains(&at.timestamp()))
                .map(|at| at.format("%Y-%m-%dT%H:%MZ").to_string()),
        }
    }
}

/// Whether a value says nothing.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => js::trim(text).is_empty(),
        Value::Array(entries) => entries.iter().all(is_blank),
        _ => false,
    }
}

/// The entries of a list as texts, or the one value.
fn texts_of(value: &Value) -> Vec<String> {
    let entries = value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice);
    let entries = entries.iter().filter(|entry| !is_blank(entry));
    entries.map(js::value_to_string).collect()
}

fn number_of(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => js::number(text),
        _ => return None,
    };
    number.is_finite().then_some(number)
}

fn yes_or_no(value: &Value) -> Option<bool> {
    match (value, value.as_str()) {
        (Value::Bool(yes), _) => Some(*yes),
        (_, Some(YES)) => Some(true),
        (_, Some(NO)) => Some(false),
        _ => None,
    }
}

/// "2026-10-15".
fn is_day(text: &str) -> bool {
    text.len() == 10 && NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

/// A moment: as it is kept, or in seconds as a picker sends it.
fn moment_of(value: &Value) -> Option<DateTime<Utc>> {
    match value.as_i64() {
        Some(seconds) => DateTime::from_timestamp(seconds, 0),
        None => moment(value),
    }
}

/// The first eight digits of a text's hash.
fn fingerprint(text: &str) -> String {
    let mut hash = hex::encode(Sha256::digest(text));
    hash.truncate(8);
    hash
}

/// What the option at `index` is picked as: not its own text, which can hold a comma, be longer
/// than a chat sends, or be another by the time the form is sent.
fn token(index: usize, option: &str) -> String {
    format!("o{index}_{}", fingerprint(option))
}

/// A field the form asks for.
struct Asked {
    definition: Definition,
    kind: Kind,
    /// What can be picked: what the field offers, and after it what the incident holds that the
    /// field no longer offers.
    options: Vec<String>,
    /// How many of them the field offers.
    offered: usize,
    /// What the incident holds.
    held: Value,
}

impl Asked {
    fn new(definition: Definition, kind: Kind, held: Value) -> Self {
        // One that holds what its picker cannot show is asked for as text: a picker that opened
        // empty would clear it as soon as another field is saved.
        let kind = kind.plain(&held).map_or(Kind::Line, |_| kind);
        let mut options = Vec::new();
        let mut offered = 0;
        if matches!(kind, Kind::One | Kind::Several) {
            let own = dropdown_options::values(definition.rules.dropdown_options.as_deref());
            options = ou_config::each_once(own);
            offered = options.len();
            options = ou_config::each_once(options.into_iter().chain(texts_of(&held)));
        }
        Self {
            definition,
            kind,
            options,
            offered,
            held,
        }
    }

    /// Whether a form can show all of what it holds.
    fn fits(&self) -> bool {
        !matches!(self.kind, Kind::Line | Kind::Lines)
            || js::utf16_len(&value_text(&self.held)) <= MAX_TEXT
    }

    fn field(&self) -> FormField {
        let name = self.definition.rules.name.as_str();
        let choices = || -> Vec<FormChoice> {
            let options = self.options.iter().enumerate();
            let choice = |(index, option): (usize, &String)| {
                let label = if index < self.offered {
                    option.clone()
                } else {
                    format!("{option} (no longer an option)")
                };
                let label = fit_text_to_length(&label, MAX_OPTION, "…");
                FormChoice::new(token(index, option), label)
            };
            options.map(choice).collect()
        };
        let picked = || -> Vec<String> {
            let held: HashSet<String> = texts_of(&self.held).into_iter().collect();
            let options = self.options.iter().enumerate();
            let is_held = options.filter(|(_, option)| held.contains(*option));
            is_held
                .map(|(index, option)| token(index, option))
                .collect()
        };
        let plain = || self.kind.plain(&self.held).filter(|text| !text.is_empty());
        let (placeholder, asks) = match self.kind {
            Kind::Line | Kind::Lines => {
                let is_multiline = self.kind == Kind::Lines;
                let text = value_text(&self.held);
                (name, Asks::Text { is_multiline, text })
            }
            Kind::Number => ("", Asks::Number(plain().unwrap_or_default())),
            Kind::YesNo => {
                let choices = vec![FormChoice::new(YES, "Yes"), FormChoice::new(NO, "No")];
                let picked = plain();
                ("Select an option", Asks::One { choices, picked })
            }
            Kind::One => {
                let (choices, picked) = (choices(), picked().pop());
                ("Select an option", Asks::One { choices, picked })
            }
            Kind::Several => {
                let (choices, picked) = (choices(), picked());
                ("Select options", Asks::Several { choices, picked })
            }
            Kind::Day => ("", Asks::Day(plain())),
            Kind::Moment => ("", Asks::Moment(moment_of(&self.held))),
        };
        let opened_with = fingerprint(&self.kind.plain(&self.held).unwrap_or_default());
        let sent_as = format!("{PREFIX}{}_{opened_with}", self.definition.id);
        FormField {
            is_optional: true,
            ..FormField::new(&sent_as, name, placeholder, asks).hint(&self.definition.description)
        }
    }

    /// What was sent for it, and under which name; none when the form did not ask for it.
    fn sent_in<'s>(&self, sent: &'s Row) -> Option<(&'s str, &'s Value)> {
        let id = format!("{PREFIX}{}", self.definition.id);
        let mut sent = sent.iter().map(|(name, value)| (name.as_str(), value));
        sent.find(|(name, _)| name.starts_with(&id))
    }

    /// What was sent, as the field keeps it, or why it cannot. Nothing for an emptied field.
    fn read(&self, sent: &Value) -> Result<Value, &'static str> {
        if is_blank(sent) {
            return Ok(Value::Null);
        }
        let text = js::value_to_string(sent);
        match self.kind {
            Kind::Line => Ok(json!(js::trim(&text))),
            Kind::Lines => Ok(json!(text)),
            Kind::Number => number_of(sent)
                .map(js::json_number)
                .ok_or("Enter a number."),
            Kind::YesNo => yes_or_no(sent).map(Value::Bool).ok_or("Pick Yes or No."),
            Kind::One | Kind::Several => {
                let picks = picks_of(Some(sent)).into_iter();
                let options: Option<Vec<&String>> = picks.map(|token| self.option(token)).collect();
                let options = options.ok_or(
                    "The options of this field changed since the form was opened. Pick again.",
                )?;
                let options = ou_config::each_once(options);
                Ok(match (self.kind, options.first()) {
                    (_, None) => Value::Null,
                    (Kind::One, Some(option)) => json!(option),
                    _ => json!(options),
                })
            }
            Kind::Day => {
                let day = js::trim(&text);
                is_day(day).then(|| json!(day)).ok_or("Pick a date.")
            }
            Kind::Moment => moment_of(sent)
                .map(|at| json!(at.to_rfc3339_opts(SecondsFormat::Millis, true)))
                .ok_or("Pick a date and a time."),
        }
    }

    /// The option a token stands for.
    fn option(&self, sent: &str) -> Option<&String> {
        let (index, _) = sent.strip_prefix('o')?.split_once('_')?;
        let index = index.parse().ok()?;
        let option = self.options.get(index)?;
        (token(index, option) == sent).then_some(option)
    }

    /// Whether `value`, sent under `sent_as`, says what the incident holds, or what the form
    /// opened with.
    fn is_unchanged(&self, sent_as: &str, value: &Value) -> bool {
        let says = self.kind.plain(value);
        says == self.kind.plain(&self.held)
            || says.is_some_and(|says| sent_as.ends_with(&format!("_{}", fingerprint(&says))))
    }
}

/// The form, as the incident and the project's fields are now.
struct CustomFields {
    asked: Vec<Asked>,
    /// The names of the fields copied from the incident's monitor.
    copied: Vec<String>,
    /// The names of the fields that hold files.
    files: Vec<String>,
    /// How many more fields there are.
    left_out: usize,
    /// All that the incident holds.
    held: Row,
}

impl CustomFields {
    fn new(definitions: Vec<Definition>, held: Row, has_monitor: bool) -> Self {
        let mut form = Self {
            asked: Vec::new(),
            copied: Vec::new(),
            files: Vec::new(),
            left_out: 0,
            held,
        };
        for definition in definitions {
            let name = &definition.rules.name;
            let Some(kind) = Kind::of_type(definition.rules.custom_field_type.as_deref()) else {
                form.files.push(name.clone());
                continue;
            };
            if definition.is_copy && has_monitor {
                form.copied.push(name.clone());
                continue;
            }
            let held = form.held.get(name).cloned().unwrap_or_default();
            let asked = Asked::new(definition, kind, held);
            if form.asked.len() < MAX_FIELDS && asked.fits() {
                form.asked.push(asked);
            } else {
                form.left_out += 1;
            }
        }
        form
    }

    /// The new values of the fields that were changed in a sent form, by name and in the form's
    /// order, nothing for an emptied one; or what has to be corrected first.
    fn changes(&self, sent: &Row) -> Result<Vec<(String, Value)>, FormProblems> {
        let mut changes = Vec::new();
        let mut problems = FormProblems::new();
        for asked in &self.asked {
            let Some((sent_as, value)) = asked.sent_in(sent) else {
                continue;
            };
            let name = &asked.definition.rules.name;
            let wrong = |words: &str| FormProblem {
                name: Some(name.clone()),
                ..problem(sent_as, words)
            };
            match asked.read(value) {
                Err(words) => problems.push(wrong(words)),
                Ok(value) if asked.is_unchanged(sent_as, &value) => {}
                Ok(value) => {
                    changes.push((name.clone(), value.clone()));
                    problems.extend(self.refused(asked, value).map(|why| wrong(&why)));
                }
            }
        }
        if problems.is_empty() {
            Ok(changes)
        } else {
            Err(problems)
        }
    }

    /// Why the field does not take a value, as whoever saves it in the dashboard is told.
    fn refused(&self, asked: &Asked, value: Value) -> Option<String> {
        let rules = &asked.definition.rules;
        let written = Value::Object(row_of([(rules.name.as_str(), value)]));
        let held = Value::Object(self.held.clone());
        let errors =
            validate_custom_field_values(std::slice::from_ref(rules), &written, Some(&held));
        errors.into_iter().next().map(|error| error.message)
    }

    /// What is said under the fields: how one is cleared, and what is left out.
    fn note(&self, product: &str) -> MarkdownText {
        let mut parts = vec![said("Leave a field empty to clear it.")];
        if !self.copied.is_empty() {
            let end = if self.copied.len() == 1 {
                " is copied from the incident's monitor, so it is not here."
            } else {
                " are copied from the incident's monitor, so they are not here."
            };
            let names = bold_names(&self.copied);
            parts.push(FeedMarkdown::template(
                &["", end],
                &[MarkdownArg::Markdown(&names)],
            ));
        }
        if !self.files.is_empty() {
            let names = bold_names(&self.files);
            parts.push(FeedMarkdown::template(
                &["Files for ", " are added and downloaded in ", "."],
                &[MarkdownArg::Markdown(&names), MarkdownArg::Text(product)],
            ));
        }
        match self.left_out {
            0 => {}
            1 => parts.push(said(&format!(
                "1 more field doesn't fit here: edit it in {product}."
            ))),
            more => parts.push(said(&format!(
                "{more} more fields don't fit here: edit them in {product}."
            ))),
        }
        let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&parts, " ")
    }

    /// Why there is nothing to ask for, and where to go instead.
    fn why_it_is_empty(&self, product: &str) -> String {
        if self.left_out > 0 {
            format!("The custom fields you can edit here hold more text than a form in chat takes. Edit them in {product}, on the incident's Custom Fields page.")
        } else if !self.files.is_empty() {
            format!("The custom fields you can edit here hold files, which can't be uploaded from chat. Add and download them in {product}, on the incident's Custom Fields page.")
        } else if !self.copied.is_empty() {
            format!("Every custom field of this incident is copied from its monitor, so there is nothing to edit here. Change them on the monitor in {product}.")
        } else {
            format!("This project has no incident custom fields yet. Add them in {product} under Incidents → Settings → Fields & Workflow → Custom Fields.")
        }
    }
}

impl FormAbout<'_> {
    /// The incident and its custom fields, for a member who may read it and change them.
    async fn custom_fields(&self) -> Result<(PressedRecord, CustomFields), ChatRefusal> {
        let action = self.press.action();
        let row = self.read(&[COLUMN], &action).await?;
        let (service, member) = (self.forms.service, self.forms.member);
        let data = row_of([(COLUMN, json!({}))]);
        let table = self.press.kind.table();
        assert_may_update(service, member, table, self.id, &data, &action).await?;
        let definitions = self.definitions().await?;
        let has_monitor = self
            .has_monitor()
            .await
            .map_err(|error| unreadable(&error))?;
        let held = match row.get(COLUMN) {
            Some(Value::Object(held)) => held.clone(),
            _ => Row::new(),
        };
        let fields = CustomFields::new(definitions, held, has_monitor);
        Ok((self.record(&action).await?, fields))
    }

    /// The custom fields of the project's incidents, in the project's own order.
    async fn definitions(&self) -> Result<Vec<Definition>, ChatRefusal> {
        let columns = [
            "_id",
            "name",
            "description",
            "customFieldType",
            "dropdownOptions",
            "mapFromResourceType",
            "mapFromCustomFieldName",
            "sortOrder",
        ];
        let select = row_of(columns.map(|column| (column, json!(true))));
        let oldest_first = row_of([("createdAt", json!("ASC"))]);
        let (service, member) = (self.forms.service, self.forms.member);
        let mut rows = find_as_member(
            service,
            member,
            "IncidentCustomField",
            Row::new(),
            &select,
            &oldest_first,
            MAX_ROWS,
        )
        .await
        .map_err(|error| write_refusal(error, "see this project's incident custom fields"))?;
        // Those the project put in no place come last.
        rows.sort_by_key(|row| {
            let place = row.get("sortOrder").and_then(Value::as_i64);
            place.unwrap_or(i64::MAX)
        });
        Ok(rows.iter().filter_map(Definition::of).collect())
    }

    /// Whether the incident has a monitor that fields can be copied from.
    async fn has_monitor(&self) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                SELECT 1 FROM "IncidentMonitor" AS "of"
                JOIN "Monitor" ON "Monitor"."_id" = "of"."monitorId"
                WHERE "of"."incidentId" = $1 AND "Monitor"."deletedAt" IS NULL)"#,
        )
        .bind(self.id)
        .fetch_one(self.forms.pool)
        .await
    }

    pub(super) async fn custom_fields_form(&self) -> Result<FormView, ChatRefusal> {
        let (record, fields) = self.custom_fields().await?;
        let product = self.forms.product_name;
        if fields.asked.is_empty() {
            return Err(ChatRefusal::Said(fields.why_it_is_empty(product)));
        }
        Ok(FormView {
            title: "Edit Custom Fields",
            heading: Some(record.heading),
            note: Some(fields.note(product)),
            fields: fields.asked.iter().map(Asked::field).collect(),
        })
    }

    /// What has to be corrected in a sent form, as the project asks for its fields now.
    pub(super) async fn custom_field_problems(
        &self,
        sent: &Row,
    ) -> Result<FormProblems, ChatRefusal> {
        let (_, fields) = self.custom_fields().await?;
        Ok(fields.changes(sent).err().unwrap_or_default())
    }

    pub(super) async fn send_custom_fields(&self, sent: &Row) -> Result<FormSent, ChatRefusal> {
        let (record, fields) = self.custom_fields().await?;
        let changes = match fields.changes(sent) {
            Ok(changes) => changes,
            Err(problems) => return Ok(FormSent::Wrong(problems)),
        };
        let name = MarkdownArg::Markdown(&record.name);
        if changes.is_empty() {
            let unchanged = [
                "Nothing changed: the custom fields of ",
                " are as they were.",
            ];
            return Ok(FormSent::Unchanged(ChatAnswer {
                markdown: FeedMarkdown::template(&unchanged, &[name]).into_string(),
                text: format!("Nothing changed on {}", record.label),
            }));
        }
        let mut held = fields.held;
        for (field, value) in &changes {
            if value.is_null() {
                held.remove(field);
            } else {
                held.insert(field.clone(), value.clone());
            }
        }
        let (service, member) = (self.forms.service, self.forms.member);
        let data = row_of([(COLUMN, Value::Object(held))]);
        let (table, action) = (self.press.kind.table(), self.press.action());
        update_as_member(service, member, table, self.id, data, &action).await?;
        let changed: Vec<&str> = changes.iter().map(|(field, _)| field.as_str()).collect();
        Ok(FormSent::Done(ChatAnswer {
            markdown: FeedMarkdown::template(
                &["📝 Updated ", " on ", "."],
                &[MarkdownArg::Markdown(&bold_names(&changed)), name],
            )
            .into_string(),
            text: format!("Updated {} on {}", join_names(&changed), record.label),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: &Value) -> Row {
        value.as_object().cloned().unwrap_or_default()
    }

    /// A field; `more` are further columns of its row.
    fn definition(id: u128, name: &str, field_type: &str, more: &Value) -> Option<Definition> {
        let mut row = row(more);
        row.insert("_id".to_owned(), json!(Uuid::from_u128(id)));
        row.insert("name".to_owned(), json!(name));
        row.insert("customFieldType".to_owned(), json!(field_type));
        Definition::of(&row)
    }

    /// One field of each type.
    fn definitions() -> Vec<Definition> {
        let options = json!({ "dropdownOptions": "High, or higher\nLow\nLow\n" });
        let none = json!({});
        [
            ("Service", "Text", &none),
            ("Summary", "Markdown", &none),
            ("Users", "Number", &none),
            ("Breach", "Boolean", &none),
            ("Impact", "Dropdown", &options),
            ("Regions", "MultiSelectDropdown", &options),
            ("Due", "Date", &none),
            ("Called", "DateTime", &none),
        ]
        .into_iter()
        .zip(1..)
        .filter_map(|((name, field_type, more), id)| definition(id, name, field_type, more))
        .collect()
    }

    fn held() -> Value {
        json!({
            "Service": "Checkout", "Summary": "One\r\ntwo", "Users": 1200, "Breach": false,
            "Impact": "Low", "Regions": ["Low", "Gone"], "Due": "2026-10-14T22:00:00.000Z",
            "Called": "2026-10-15T09:30:20.000Z", "Not a field": 1,
        })
    }

    fn form(held: &Value) -> CustomFields {
        CustomFields::new(definitions(), row(held), true)
    }

    /// What is sent when nobody touches the form, but for these fields.
    fn sent(form: &CustomFields, typed: &Value) -> Row {
        let untouched = |field: &FormField| match &field.asks {
            Asks::Text { text, .. } | Asks::Number(text) => json!(text),
            Asks::One { picked, .. } => json!(picked),
            Asks::Several { picked, .. } => json!(picked),
            Asks::Day(day) => json!(day),
            Asks::Moment(at) => json!(at.map(|at| at.timestamp())),
        };
        let fields = form.asked.iter().map(|asked| {
            let field = asked.field();
            let value = typed.get(&field.label).cloned();
            let value = value.unwrap_or_else(|| untouched(&field));
            (field.name, value)
        });
        fields.collect()
    }

    /// What `sent` changes, or what is wrong with it.
    fn changes(form: &CustomFields, sent: &Row) -> Vec<(String, Value)> {
        let refused = |problems| vec![("wrong".to_owned(), json!(format!("{problems:?}")))];
        form.changes(sent).unwrap_or_else(refused)
    }

    /// What is wrong with a sent form, by the names of its fields.
    fn wrong(form: &CustomFields, typed: &Value) -> Vec<(String, String)> {
        let sent = sent(form, typed);
        let problems = form.changes(&sent).err().unwrap_or_default();
        let named = |problem: FormProblem| {
            assert!(sent.contains_key(&problem.field), "{problem:?}");
            Some((problem.name?, problem.words))
        };
        problems.into_iter().filter_map(named).collect()
    }

    #[test]
    fn a_form_opens_with_what_the_incident_holds() {
        let fields: Vec<FormField> = form(&held()).asked.iter().map(Asked::field).collect();
        assert!(fields.iter().all(|field| field.is_optional));
        let asks: Vec<&Asks> = fields.iter().map(|field| &field.asks).collect();
        let choices = |labels: &[(&str, &str)]| -> Vec<FormChoice> {
            let choices = labels.iter().enumerate();
            let choice = |(at, (option, label)): (usize, &(&str, &str))| {
                FormChoice::new(token(at, option), *label)
            };
            choices.map(choice).collect()
        };
        let own = [("High, or higher", "High, or higher"), ("Low", "Low")];
        let gone = ("Gone", "Gone (no longer an option)");
        assert_eq!(
            asks,
            [
                &Asks::Text {
                    is_multiline: false,
                    text: "Checkout".to_owned()
                },
                &Asks::Text {
                    is_multiline: true,
                    text: "One\r\ntwo".to_owned()
                },
                &Asks::Number("1200".to_owned()),
                &Asks::One {
                    choices: vec![
                        FormChoice::new("true", "Yes"),
                        FormChoice::new("false", "No")
                    ],
                    picked: Some("false".to_owned())
                },
                &Asks::One {
                    choices: choices(&own),
                    picked: Some(token(1, "Low"))
                },
                &Asks::Several {
                    choices: choices(&[own[0], own[1], gone]),
                    picked: vec![token(1, "Low"), token(2, "Gone")]
                },
                // Midnight in Berlin.
                &Asks::Day(Some("2026-10-15".to_owned())),
                &Asks::Moment(moment(&json!("2026-10-15T09:30:20.000Z"))),
            ]
        );
    }

    #[test]
    fn only_what_was_changed_is_written() {
        let form = form(&held());
        assert_eq!(changes(&form, &sent(&form, &json!({}))), []);
        // Slack sends a picker's seconds; Microsoft Teams all picks in one text.
        let regions = format!("{},{}", token(0, "High, or higher"), token(2, "Gone"));
        let typed = json!({
            "Service": " Search ", "Summary": "One\ntwo\n", "Users": " 1.5e3", "Breach": "true",
            "Impact": null, "Regions": regions, "Due": "2026-10-16", "Called": 1_792_056_660,
        });
        assert_eq!(
            changes(&form, &sent(&form, &typed)),
            [
                ("Service", json!("Search")),
                ("Users", json!(1500)),
                ("Breach", json!(true)),
                ("Impact", Value::Null),
                ("Regions", json!(["High, or higher", "Gone"])),
                ("Due", json!("2026-10-16")),
                ("Called", json!("2026-10-15T09:31:00.000Z")),
            ]
            .map(|(name, value)| (name.to_owned(), value))
        );
    }

    #[test]
    fn a_field_nobody_touched_keeps_what_was_saved_since() {
        let opened = form(&held());
        let mut now = held();
        now["Service"] = json!("Search");
        now["Impact"] = json!("High, or higher");
        let sent = sent(&opened, &json!({ "Users": "7" }));
        let users = [("Users".to_owned(), json!(7))];
        assert_eq!(changes(&form(&now), &sent), users);
        // A form that was opened before its fields were sent under such names.
        let old = Row::from_iter([(format!("{PREFIX}{}", Uuid::from_u128(1)), json!("Checkout"))]);
        assert_eq!(changes(&opened, &old), []);
        let service = [("Service".to_owned(), json!("Checkout"))];
        assert_eq!(changes(&form(&now), &old), service);
    }

    #[test]
    fn what_a_field_does_not_take_is_said_under_it() {
        let typed = json!({
            "Users": "many", "Breach": "maybe", "Impact": "o1_00000000", "Due": "2026-02-30",
            "Called": "soon",
        });
        let asked_again =
            "The options of this field changed since the form was opened. Pick again.";
        assert_eq!(
            wrong(&form(&held()), &typed),
            [
                ("Users", "Enter a number."),
                ("Breach", "Pick Yes or No."),
                ("Impact", asked_again),
                ("Due", "Pick a date."),
                ("Called", "Pick a date and a time."),
            ]
            .map(|(name, problem)| (name.to_owned(), problem.to_owned()))
        );
    }

    #[test]
    fn what_a_picker_cannot_show_is_asked_for_as_text() {
        let odd = json!({
            "Users": "about 40", "Breach": "maybe", "Impact": ["Low", "Gone"], "Due": "tomorrow",
            "Called": "at noon",
        });
        let form = form(&odd);
        let text_of = |name: &str| {
            let field = form
                .asked
                .iter()
                .map(Asked::field)
                .find(|field| field.label == name);
            match field.map(|field| field.asks) {
                Some(Asks::Text { text, .. }) => text,
                asks => format!("{name} is not asked for as text: {asks:?}"),
            }
        };
        assert_eq!(text_of("Users"), "about 40");
        assert_eq!(text_of("Breach"), "maybe");
        assert_eq!(text_of("Impact"), "Low, Gone");
        assert_eq!(text_of("Due"), "tomorrow");
        assert_eq!(text_of("Called"), "at noon");
        assert_eq!(changes(&form, &sent(&form, &json!({}))), []);
        assert_eq!(
            wrong(&form, &json!({ "Users": "about 50" })),
            [(
                "Users".to_owned(),
                r#""Users" holds a number, but was sent "about 50"."#.to_owned()
            )]
        );
    }

    #[test]
    fn a_moment_before_slack_s_picker_starts_is_asked_for_as_text() {
        let early = "1999-12-31T23:00:00.000Z";
        let form = form(&json!({ "Called": early }));
        let mut fields = form.asked.iter().map(Asked::field);
        let called = fields.find(|field| field.label == "Called");
        let text = Asks::Text {
            is_multiline: false,
            text: early.to_owned(),
        };
        assert_eq!(called.map(|field| field.asks), Some(text));
        assert_eq!(changes(&form, &sent(&form, &json!({}))), []);
    }

    #[test]
    fn the_form_says_what_it_leaves_out() {
        let copy = json!({ "mapFromResourceType": "Monitor", "mapFromCustomFieldName": "Tier" });
        let all = |has_monitor: bool| {
            let fields = [
                definition(1, "Tier", "Text", &copy),
                definition(2, "Region", "Text", &copy),
                definition(3, "Contract", "File", &json!({})),
                definition(4, "Report", "Markdown", &json!({})),
            ];
            let held = json!({ "Report": "a".repeat(MAX_TEXT + 1) });
            CustomFields::new(
                fields.into_iter().flatten().collect(),
                row(&held),
                has_monitor,
            )
        };
        let form = all(true);
        assert!(form.asked.is_empty());
        assert_eq!(
            form.note("Acme").as_str(),
            "Leave a field empty to clear it. **Tier** and **Region** are copied from the incident's monitor, so they are not here. Files for **Contract** are added and downloaded in Acme. 1 more field doesn't fit here: edit it in Acme."
        );
        assert!(form
            .why_it_is_empty("Acme")
            .contains("more text than a form"));
        // Nothing to copy from: they are typed.
        let names = |form: &CustomFields| -> Vec<String> {
            form.asked.iter().map(|asked| asked.field().label).collect()
        };
        assert_eq!(names(&all(false)), ["Tier", "Region"]);

        let many = (0..45).filter_map(|id| definition(id, &format!("F{id}"), "Text", &json!({})));
        let form = CustomFields::new(many.collect(), Row::new(), false);
        assert_eq!((form.asked.len(), form.left_out), (40, 5));
        assert_eq!(
            form.note("Acme").as_str(),
            "Leave a field empty to clear it. 5 more fields don't fit here: edit them in Acme."
        );
    }
}
