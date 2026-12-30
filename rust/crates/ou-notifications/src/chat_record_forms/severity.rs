//! Change Severity of an incident.

use ou_markdown::{FeedMarkdown, MarkdownArg};
use uuid::Uuid;

use super::{
    id_in, id_value, problem, row_of, unreadable, Asks, FormAbout, FormChoice, FormField,
    FormProblems, FormSent, FormView,
};
use crate::chat_answers::{bold_link, ChatAnswer, PressedRecord};
use crate::chat_create::ListKind;
use crate::chat_members::{assert_may_update, update_as_member, ChatRefusal};
use crate::chat_reader::{text_of, Row};

const FIELD: &str = "incidentSeverity";
const COLUMN: &str = "incidentSeverityId";

pub(super) fn problems(sent: &Row) -> FormProblems {
    match id_in(sent, &[FIELD]) {
        Some(_) => FormProblems::new(),
        None => vec![problem(FIELD, "Pick a severity.")],
    }
}

impl FormAbout<'_> {
    /// The incident and its severity, for a member who may read it and change its severity to
    /// `severity`.
    async fn record_to_grade(
        &self,
        severity: Uuid,
        action: &str,
    ) -> Result<(PressedRecord, Option<String>), ChatRefusal> {
        let (service, member) = (self.forms.service, self.forms.member);
        let row = self.read(&["title", COLUMN], action).await?;
        let data = row_of([(COLUMN, id_value(severity))]);
        let table = self.press.kind.table();
        assert_may_update(service, member, table, self.id, &data, action).await?;
        let present = text_of(&row, COLUMN).map(str::to_owned);
        Ok((self.record(action).await?, present))
    }

    pub(super) async fn severity_form(&self) -> Result<FormView, ChatRefusal> {
        let action = self.press.action();
        let (record, present) = self.record_to_grade(Uuid::nil(), &action).await?;
        let severities = self
            .reader()
            .choices(ListKind::IncidentSeverities)
            .await
            .map_err(|error| unreadable(&error))?;
        if severities.choices.is_empty() {
            return Err(ChatRefusal::Said(format!(
                "This project has no incident severities you can pick. Add one in {} under Incidents → Settings → States & Severities → Incident Severity, or ask a Project Admin for access to them.",
                self.forms.product_name
            )));
        }
        let choices: Vec<FormChoice> = severities
            .choices
            .into_iter()
            .map(FormChoice::from)
            .collect();
        let picked = present.filter(|id| choices.iter().any(|choice| &choice.value == id));
        let asks = Asks::One { choices, picked };
        Ok(FormView {
            title: "Change Severity",
            heading: Some(record.heading),
            fields: vec![FormField::new(
                FIELD,
                "Incident Severity",
                "Select Incident Severity",
                asks,
            )],
            note: None,
        })
    }

    pub(super) async fn send_severity(&self, sent: &Row) -> Result<FormSent, ChatRefusal> {
        let action = self.press.action();
        let Some(id) = id_in(sent, &[FIELD]) else {
            return Ok(FormSent::Wrong(problems(sent)));
        };
        let (record, present) = self.record_to_grade(id, &action).await?;
        let severity = self
            .picked("IncidentSeverity", id, &["_id", "name"], "severity")
            .await?;
        let name = text_of(&severity, "name").unwrap_or("the severity you picked");
        let answer = |icon: &str, is: &str, end: &str| ChatAnswer {
            markdown: FeedMarkdown::template(
                &[icon, &format!(" is {is} "), end],
                &[
                    MarkdownArg::Markdown(&record.name),
                    MarkdownArg::Markdown(&bold_link(name, None)),
                ],
            )
            .into_string(),
            text: format!("{} is {is} {name}", record.label),
        };
        if present.is_some_and(|present| present.eq_ignore_ascii_case(&id.to_string())) {
            return Ok(FormSent::Unchanged(answer(
                "",
                "already",
                ". Nothing changed.",
            )));
        }
        let (service, member) = (self.forms.service, self.forms.member);
        let data = row_of([(COLUMN, id_value(id))]);
        let table = self.press.kind.table();
        update_as_member(service, member, table, self.id, data, &action).await?;
        Ok(FormSent::Done(answer("⚠️ ", "now", ".")))
    }
}
