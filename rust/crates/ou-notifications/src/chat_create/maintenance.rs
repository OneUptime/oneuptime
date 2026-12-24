//! The form that plans a maintenance event, and what becomes of a sent one (Node's
//! `MicrosoftTeamsScheduledMaintenanceActions` and `SlackScheduledMaintenanceActions`).

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_markdown::{cut_to_length, FeedMarkdown, MarkdownArg};
use serde_json::json;

use super::choices::{ChoiceList, ListKind};
use super::{picked, set_list, set_monitors, Created, Creates};
use crate::chat_answers::ChatAnswer;
use crate::chat_members::ChatRefusal;
use crate::chat_reader::{text_of, ChatReader, Row};
use crate::workspace_message_time::date_and_time;

/// The longest an event's title may be.
pub(crate) const MAX_TITLE_LENGTH: usize = 100;

/// A start picked for "now" may have gone by while the form was filled in.
const START_MAY_BE_PAST_BY: TimeDelta = TimeDelta::minutes(5);

/// When an event starts that was picked to start at `picked`. None when that is past.
pub(crate) fn start_of(picked: DateTime<Utc>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    (now.signed_duration_since(picked) <= START_MAY_BE_PAST_BY).then(|| picked.max(now))
}

/// What the form lists, and the title it starts with.
#[derive(Debug, Clone)]
pub(crate) struct MaintenanceForm {
    pub(crate) title: String,
    pub(crate) monitors: ChoiceList,
    pub(crate) monitor_statuses: ChoiceList,
    pub(crate) labels: ChoiceList,
}

/// The form, sent. Its fields have the names Node's forms gave them.
#[derive(Debug, Clone)]
pub(crate) struct SubmittedMaintenance {
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) starts_at: DateTime<Utc>,
    pub(crate) ends_at: DateTime<Utc>,
    monitors: Vec<String>,
    monitor_status: Option<String>,
    labels: Vec<String>,
}

impl SubmittedMaintenance {
    /// Each chat sends the start and the end in its own way.
    pub(crate) fn read(sent: &Row, starts_at: DateTime<Utc>, ends_at: DateTime<Utc>) -> Self {
        let text = |field: &str| text_of(sent, field).unwrap_or_default().to_owned();
        Self {
            title: text("scheduledMaintenanceTitle"),
            description: text("scheduledMaintenanceDescription"),
            starts_at,
            ends_at,
            monitors: picked(sent, "scheduledMaintenanceMonitors"),
            monitor_status: text_of(sent, "monitorStatus").map(str::to_owned),
            labels: picked(sent, "labels"),
        }
    }
}

impl ChatReader<'_> {
    /// The form, for the member to fill in.
    pub(crate) async fn maintenance_form(
        &self,
        title: &str,
    ) -> Result<MaintenanceForm, ChatRefusal> {
        const CREATES: Creates = Creates::Maintenance;
        self.assert_creates(CREATES)?;
        let (monitors, monitor_statuses, labels) = tokio::try_join!(
            self.choices(ListKind::Monitors),
            self.choices(ListKind::MonitorStatuses),
            self.choices(ListKind::Labels),
        )
        .map_err(|error| self.not_loaded(CREATES, &error))?;
        Ok(MaintenanceForm {
            title: cut_to_length(title.trim(), MAX_TITLE_LENGTH).to_owned(),
            monitors,
            monitor_statuses,
            labels,
        })
    }

    /// Plans the event, as the member. `note` is what the chat adds to the confirmation.
    pub(crate) async fn plan_maintenance(
        &self,
        sent: &SubmittedMaintenance,
        note: Option<&str>,
    ) -> Result<Created, ChatRefusal> {
        const CREATES: Creates = Creates::Maintenance;
        self.assert_creates(CREATES)?;
        let moment = |at: DateTime<Utc>| json!(at.to_rfc3339_opts(SecondsFormat::Millis, true));
        let mut event = Row::from_iter([
            ("title".to_owned(), json!(sent.title)),
            ("description".to_owned(), json!(sent.description)),
            ("startsAt".to_owned(), moment(sent.starts_at)),
            ("endsAt".to_owned(), moment(sent.ends_at)),
        ]);
        set_monitors(&mut event, &sent.monitors, sent.monitor_status.as_ref());
        set_list(&mut event, "labels", &sent.labels);
        let created = self.create(CREATES, event, Row::new()).await?;

        // Everybody reads when it is on their own clock.
        let line = self.created_line(CREATES, &created);
        let (starts_at, ends_at) = (date_and_time(sent.starts_at), date_and_time(sent.ends_at));
        let mut confirmation = FeedMarkdown::template(
            &["", "\n\n**Starts:** ", "\n\n**Ends:** ", ""],
            &[
                MarkdownArg::Markdown(&line),
                MarkdownArg::Markdown(&starts_at),
                MarkdownArg::Markdown(&ends_at),
            ],
        );
        if let Some(note) = note {
            confirmation = FeedMarkdown::template(
                &["", "\n\n", ""],
                &[
                    MarkdownArg::Markdown(&confirmation),
                    MarkdownArg::Text(note),
                ],
            );
        }
        Ok(Created {
            confirmation: ChatAnswer::of(confirmation),
            left_out: None,
        })
    }
}
