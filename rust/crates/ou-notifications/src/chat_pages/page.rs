//! The page itself: it goes out as the member, and its progress is shown where it was asked for.

use futures::future::join_all;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_markdown::{cut_to_length, FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::names_in_lines;
use serde_json::json;
use std::collections::BTreeSet;
use uuid::Uuid;

use super::about::{unreadable, PageSubject};
use super::answer::{paged, Shown};
use super::form::MAX_NEW_ALERT_MESSAGE_LENGTH;
use super::ChatPages;
use crate::chat_answers::ChatAnswer;
use crate::chat_members::ChatRefusal;
use crate::chat_reader::one_line;
use crate::on_call_pages::{
    OnCallPages, PageAbout, PageError, PageRecord, PageRecordKind, PageRequest, PageResult,
    PageTargets, MAX_PAGE_MESSAGE_LENGTH,
};
use crate::record_channels::live::{self, NewKept};
use crate::record_channels::record::dashboard_link;
use crate::workspace_refusal::workspace_display_name;

/// The longest title an alert holds.
const MAX_TITLE_LENGTH: usize = 500;

/// Where somebody pages from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PagePlace<'a> {
    pub(crate) channel_id: &'a str,
    pub(crate) channel_name: &'a str,
    /// The team of a Microsoft Teams channel.
    pub(crate) team_id: Option<&'a str>,
    /// A Microsoft Teams chat, rather than a channel.
    pub(crate) is_chat: bool,
}

/// A page somebody asked for in a chat.
#[derive(Debug)]
pub(crate) struct ChatPage<'a> {
    pub(crate) targets: PageTargets,
    pub(crate) message: &'a str,
    pub(crate) subject: &'a PageSubject,
    pub(crate) as_observers: bool,
    /// Where its progress is shown.
    pub(crate) place: Option<PagePlace<'a>>,
}

/// What they are told of a page that failed for a reason that is not theirs.
fn not_sent() -> ChatRefusal {
    ChatRefusal::Unavailable(
        "Nobody was paged: the page could not be sent. Please try again in a minute.".to_owned(),
    )
}

impl ChatPages<'_> {
    /// Pages as the member. What to tell them, or nothing when the place shows it all.
    pub(crate) async fn page(&self, page: ChatPage<'_>) -> Result<Option<ChatAnswer>, ChatRefusal> {
        let message = cut_to_length(page.message, MAX_NEW_ALERT_MESSAGE_LENGTH).trim();
        let (about, quoted) = match page.subject {
            PageSubject::Record(record) => {
                let message = one_line(message, MAX_PAGE_MESSAGE_LENGTH);
                let about = PageAbout::Record {
                    kind: record.kind,
                    id: record.id,
                    message: (!message.is_empty()).then(|| message.clone()),
                };
                (about, message)
            }
            PageSubject::New { .. } => {
                let title = one_line(message, MAX_TITLE_LENGTH);
                (self.new_alert(&title, message).await?, title)
            }
        };
        let request = PageRequest {
            project_id: self.reader.member.project_id,
            targets: page.targets,
            about,
            as_observers: page.as_observers,
            props: self.reader.member.props.clone(),
        };
        let pages = self.on_call.get().ok_or_else(not_sent)?.as_ref();
        let result = pages.page(request).await.map_err(|error| match error {
            PageError::NotAllowed(why) | PageError::Refused(why) => {
                ChatRefusal::Said(format!("Could not page: {why}"))
            }
            PageError::Failed => not_sent(),
        })?;
        let record = self.record_of(&result.record);
        let shown = match page.place {
            Some(place) => {
                let is_new = matches!(page.subject, PageSubject::New { .. });
                self.show(pages, &result, (&record, is_new), place).await
            }
            None => Shown::Nowhere,
        };
        // Shown there, the run of the people paged says how it went for them, and nothing of the
        // rest.
        if shown == Shown::Here && result.started_policies.is_empty() && result.left_out.is_empty()
        {
            return Ok(None);
        }
        let link = self
            .reader
            .base_url
            .map(|base| dashboard_link(base, &record));
        Ok(Some(paged(
            &result,
            link.as_deref(),
            &quoted,
            shown,
            self.reader.product_name,
        )))
    }

    /// The alert a page about something new creates: the message as its title, the whole of it as
    /// its description when the title is not all of it, and who paged from where as its root
    /// cause.
    async fn new_alert(&self, title: &str, message: &str) -> Result<PageAbout, ChatRefusal> {
        let member = &self.reader.member;
        let names = names_in_lines(self.reader.pool, member.project_id, &[member.user_id])
            .await
            .map_err(|error| unreadable(&error))?;
        let chat = workspace_display_name(self.workspace);
        let root_cause = match names.get(&member.user_id) {
            Some(name) => FeedMarkdown::template(
                &["Created by **", &format!("** from {chat} to page people.")],
                &[MarkdownArg::Text(name)],
            )
            .into_string(),
            None => format!("Created from {chat} to page people."),
        };
        Ok(PageAbout::NewAlert {
            title: title.to_owned(),
            description: (message != title).then(|| message.to_owned()),
            severity_id: None,
            root_cause: Some(root_cause),
        })
    }

    fn record_of(&self, record: &PageRecord) -> WorkspaceRecord {
        let event_type = match record.kind {
            PageRecordKind::Incident => WorkspaceEventType::Incident,
            PageRecordKind::Alert => WorkspaceEventType::Alert,
        };
        WorkspaceRecord::new(
            self.reader.member.project_id.to_string(),
            event_type,
            record.id.to_string(),
        )
    }

    /// Shows the page's progress where it was asked for: the place is kept for the record, so
    /// every run about it is shown there too, and the page's own runs are posted there now. A
    /// policy pages at once: nothing may be left to happen to its run that would post it. So does
    /// one that a rule starts for a new alert, which is there before the place is kept. A place
    /// that cannot be kept only means that the page is not followed there.
    async fn show(
        &self,
        pages: &dyn OnCallPages,
        result: &PageResult,
        (record, is_new): (&WorkspaceRecord, bool),
        place: PagePlace<'_>,
    ) -> Shown {
        if let Err(error) = self.keep_place(record, place).await {
            tracing::error!(%error, "Could not keep where a page from a chat was asked for.");
        }
        let of_policies = result.started_policies.iter().map(|policy| policy.run_id);
        let mut runs: BTreeSet<Uuid> = of_policies.chain([result.run_id]).flatten().collect();
        if is_new {
            runs.extend(pages.runs_about(&result.record).await);
        }
        join_all(runs.into_iter().map(|run_id| pages.show_run(run_id))).await;
        let Some(run_id) = result.run_id else {
            return Shown::NotHere;
        };
        let key = live::on_call_run_key(run_id);
        let project_id = self.reader.member.project_id;
        match live::find(self.reader.pool, project_id, &key, Some(place.channel_id)).await {
            Ok(kept) if !kept.is_empty() => Shown::Here,
            Ok(_) => Shown::NotHere,
            Err(error) => {
                tracing::warn!(%error, "Could not read whether a page is shown where it was asked for.");
                Shown::NotHere
            }
        }
    }

    async fn keep_place(
        &self,
        record: &WorkspaceRecord,
        place: PagePlace<'_>,
    ) -> Result<(), sqlx::Error> {
        let Some(key) = live::page_request_key(record) else {
            return Ok(());
        };
        let project_id = self.reader.member.project_id;
        let kept = live::find(self.reader.pool, project_id, &key, Some(place.channel_id)).await?;
        if !kept.is_empty() {
            return Ok(());
        }
        live::insert(
            self.reader.pool,
            NewKept {
                project_id,
                key: &key,
                workspace_type: self.workspace,
                is_chat: place.is_chat,
                channel_id: place.channel_id,
                channel_name: place.channel_name,
                team_id: place.team_id,
                // A place, and no message.
                message_id: "",
                content_hash: "",
                data: &json!({ "pagedByUserId": self.reader.member.user_id }),
            },
        )
        .await
    }
}
