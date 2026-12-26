//! Execute On-Call Policy: each policy picked pages its own people about the record (Node's
//! `WorkspaceExecuteOnCallPolicyForm`).

use ou_db_pg::{find_table, CreateBy, DbError};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::json;
use uuid::Uuid;

use super::{
    id_value, picks_of, problem, row_of, said, unreadable, Asks, FormAbout, FormChoice, FormField,
    FormProblems, FormSent, FormView, Opened,
};
use crate::chat_answers::{ChatAnswer, PressedRecord};
use crate::chat_create::ListKind;
use crate::chat_members::{write_refusal, ChatRecordKind, ChatRefusal};
use crate::chat_reader::{text_of, Row};

/// The runs of on-call policies: a row starts one.
pub(super) const RUNS: &str = "OnCallDutyPolicyExecutionLog";

const FIELD: &str = "onCallPolicy";

/// What somebody is told of a policy that did not start for no reason of theirs.
const FAULT: &str = "OneUptime could not start it. Try again in a few minutes.";

/// The column a run names a kind of record by, and what its people are told has happened.
const fn told_of(kind: ChatRecordKind) -> Option<(&'static str, &'static str)> {
    match kind {
        ChatRecordKind::Incident => Some(("triggeredByIncidentId", "Incident Created")),
        ChatRecordKind::Alert => Some(("triggeredByAlertId", "Alert Created")),
        ChatRecordKind::IncidentEpisode => {
            Some(("triggeredByIncidentEpisodeId", "Incident Episode Created"))
        }
        ChatRecordKind::AlertEpisode => {
            Some(("triggeredByAlertEpisodeId", "Alert Episode Created"))
        }
        ChatRecordKind::ScheduledMaintenance | ChatRecordKind::SecurityCase => None,
    }
}

/// The policies picked, each once and in the order picked. A value no form of OneUptime's sends is
/// left out.
fn picked(sent: &Row) -> Vec<Uuid> {
    let ids = picks_of(sent.get(FIELD)).into_iter();
    ou_config::each_once(ids.filter_map(|id| Uuid::try_parse(id).ok()))
}

pub(super) fn problems(sent: &Row) -> FormProblems {
    if picked(sent).is_empty() {
        vec![problem(FIELD, "Pick at least one on-call policy.")]
    } else {
        FormProblems::new()
    }
}

/// "1 on-call policy was", "3 on-call policies were".
fn counted(count: usize, one: &str, many: &str) -> String {
    match count {
        1 => one.to_owned(),
        count => many.replace("{n}", &count.to_string()),
    }
}

/// A policy that was not started.
struct NotStarted {
    /// What it is called, where the member may read that.
    name: Option<String>,
    why: String,
}

impl FormAbout<'_> {
    pub(super) async fn policies_form(&self) -> Result<Opened, ChatRefusal> {
        let action = self.press.action();
        let record = self.record_to_page_about(&action).await?;
        if let Some(late) = self.resolved(&record).await? {
            return Ok(Opened::Answer(late));
        }
        let policies = self
            .reader()
            .choices(ListKind::OnCallPolicies)
            .await
            .map_err(|error| unreadable(&error))?;
        if policies.choices.is_empty() {
            return Err(ChatRefusal::Said(format!(
                "No on-call policies are available to you in this project yet. Add one in the {} Dashboard under On-Call > On-Call Policies, or ask a Project Admin for access to one.",
                self.forms.product_name
            )));
        }
        let (shown, total) = (policies.choices.len(), policies.total);
        let noun = super::noun(self.press.kind);
        let until = match self.press.kind {
            ChatRecordKind::IncidentEpisode | ChatRecordKind::AlertEpisode => "episode",
            _ => noun,
        };
        let hint = format!(
            "Each policy you pick pages its people about this {noun}, level by level, until one of them answers or the {until} is resolved."
        );
        let asks = Asks::Several {
            choices: policies.choices.into_iter().map(FormChoice::from).collect(),
            picked: Vec::new(),
        };
        let field = FormField::new(FIELD, "On-Call Policies", "Select On-Call Policies", asks);
        Ok(Opened::Form(FormView {
            title: "Execute On-Call Policy",
            heading: None,
            fields: vec![field.hint(&hint)],
            note: (total > shown).then(|| {
                said(&format!(
                    "Showing the first {shown} of {total} on-call policies, by name."
                ))
            }),
        }))
    }

    /// The record, for a member who may read it and start a run about it.
    async fn record_to_page_about(&self, action: &str) -> Result<PressedRecord, ChatRefusal> {
        self.may_create(RUNS, self.run(None)?, action).await?;
        self.read(&[], action).await?;
        self.record(action).await
    }

    /// The row that starts a run of `policy`.
    fn run(&self, policy: Option<Uuid>) -> Result<Row, ChatRefusal> {
        let Some((column, event)) = told_of(self.press.kind) else {
            return Err(ChatRefusal::Said(
                "On-call policies are executed for incidents, alerts and episodes.".to_owned(),
            ));
        };
        let mut run = row_of([
            (column, id_value(self.id)),
            ("userNotificationEventType", json!(event)),
        ]);
        if let Some(policy) = policy {
            run.insert("onCallDutyPolicyId".to_owned(), id_value(policy));
        }
        Ok(run)
    }

    /// What there is to say when the record is resolved: nobody is paged about it any more.
    async fn resolved(&self, record: &PressedRecord) -> Result<Option<ChatAnswer>, ChatRefusal> {
        let (pool, service) = (self.forms.pool, self.forms.service);
        record
            .resolved(pool, service, "no on-call policy was started")
            .await
            .map_err(|error| unreadable(&error))
    }

    pub(super) async fn send_policies(&self, sent: &Row) -> Result<FormSent, ChatRefusal> {
        let action = self.press.action();
        let record = self.record_to_page_about(&action).await?;
        if let Some(late) = self.resolved(&record).await? {
            return Ok(FormSent::NotDone(late));
        }
        let picked = picked(sent);
        let mut not_started = Vec::new();
        // One that is refused does not stop the next: each is a run of its own.
        for policy in &picked {
            let run = self.run(Some(*policy))?;
            let Err(error) = self.start(run).await else {
                continue;
            };
            if picked.len() == 1 {
                return Err(write_refusal(error, &action));
            }
            not_started.push(NotStarted {
                name: self.name_of_policy(*policy).await,
                why: why_not(error),
            });
        }
        let started = picked.len() - not_started.len();
        if not_started.is_empty() {
            let started = counted(
                started,
                "On-call policy started",
                "{n} on-call policies started",
            );
            return Ok(FormSent::Done(ChatAnswer {
                markdown: said(&format!("✅ {started}.")).into_string(),
                text: started,
            }));
        }
        let answer = some_not_started(&not_started, started);
        Ok(if started == 0 {
            FormSent::NotDone(answer)
        } else {
            FormSent::DoneBut(answer)
        })
    }

    /// Starts a run as the member.
    async fn start(&self, run: Row) -> Result<(), DbError> {
        let member = self.forms.member;
        let runs = find_table(RUNS)
            .ok_or_else(|| DbError::Database(format!("{RUNS} is not in the schema")))?;
        let mut run = CreateBy::new(run, member.props.clone());
        let project_id = id_value(member.project_id);
        run.data.insert("projectId".to_owned(), project_id);
        self.forms.service.create_with(runs, run).await.map(drop)
    }

    async fn name_of_policy(&self, policy: Uuid) -> Option<String> {
        let by_id = row_of([("_id", id_value(policy))]);
        let found = self
            .reader()
            .find(
                "OnCallDutyPolicy",
                by_id,
                &["_id", "name"],
                ("name", "ASC"),
                1,
            )
            .await;
        let found = found.unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not read the name of an on-call policy.");
            Vec::new()
        });
        text_of(found.first()?, "name").map(str::to_owned)
    }
}

/// Why a policy was not started: a refusal says it in its own words, and a fault is OneUptime's.
fn why_not(error: DbError) -> String {
    match error {
        DbError::NotAuthorized(why)
        | DbError::Forbidden(why)
        | DbError::BadData(why)
        | DbError::NotFound(why)
        | DbError::Conflict(why)
        | DbError::PaymentRequired(why) => why,
        error => {
            tracing::error!(%error, "Could not start an on-call policy picked in a chat.");
            FAULT.to_owned()
        }
    }
}

/// Which policies were not started, each with why, and how many others were.
fn some_not_started(not_started: &[NotStarted], started: usize) -> ChatAnswer {
    let title = counted(
        not_started.len(),
        "1 on-call policy was not started",
        "{n} on-call policies were not started",
    );
    let others = (started > 0).then(|| {
        counted(
            started,
            "The other on-call policy was started.",
            "The other {n} on-call policies were started.",
        )
    });
    let reasons: Vec<MarkdownText> = not_started
        .iter()
        .map(|policy| match &policy.name {
            Some(name) => FeedMarkdown::template(
                &["**", "**: ", ""],
                &[MarkdownArg::Text(name), MarkdownArg::Text(&policy.why)],
            ),
            None => said(&policy.why),
        })
        .collect();
    let reasons: Vec<MarkdownArg<'_>> = reasons.iter().map(MarkdownArg::Markdown).collect();
    let reasons = FeedMarkdown::bullet_list(&reasons, None);
    let heading = format!("{title}:");
    let mut parts = vec![MarkdownArg::Text(&heading), MarkdownArg::Markdown(&reasons)];
    parts.extend(others.as_deref().map(MarkdownArg::Text));
    let names: Vec<&str> = not_started
        .iter()
        .filter_map(|policy| policy.name.as_deref())
        .collect();
    let named = if names.is_empty() {
        format!("{title}.")
    } else {
        format!("{title}: {}.", names.join(", "))
    };
    ChatAnswer {
        markdown: FeedMarkdown::join(&parts, "\n\n").into_string(),
        text: [Some(named), others]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
    }
}
