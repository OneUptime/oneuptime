//! Paging people from a chat: `/oneuptime page @nawaz The checkout API is throwing 500s` (Node's
//! `WorkspacePage`).
//!
//! Each chat reads its own command, people and form. What a page is about, whom it reaches, what
//! the form offers and what the person who paged is told are the same in every chat, and are
//! here:
//!
//! - in the channel of an incident or an alert the page is about that record; anywhere else it
//!   creates an alert, whose title is the message;
//! - with somebody mentioned whom OneUptime can tell, and a message where one is needed, the page
//!   goes out at once; anything else opens a form with what was typed filled in;
//! - it pages as the member the chat account is connected to: what they may not read is not
//!   offered, and what they may not do is refused.

mod about;
mod answer;
mod choices;
mod command;
mod form;
mod page;
mod people;
mod text;

use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::workspace_messaging::WorkspaceType;
use serde_json::{Map, Value};

pub(crate) use about::{record_of_channel, record_of_value, PageSubject};
pub(crate) use answer::paging;
pub(crate) use choices::{Choice, ChoiceKind};
pub(crate) use command::{PageAsked, SUBMIT_PAGE_ABOUT_INCIDENT, VIEW_PAGE_ABOUT_INCIDENT};
pub(crate) use form::{PageForm, SubmittedPage, OBSERVERS, RESPONDERS};
pub(crate) use page::{ChatPage, PagePlace};
pub(crate) use people::MentionedMember;
pub(crate) use text::{MentionedGroup, MentionedPerson, PageText, PageToken};

use crate::chat_members::{try_find_readable, ChatRefusal, TRY_AGAIN_MESSAGE};
use crate::chat_reader::{ChatReader, Row};
use crate::on_call_pages::OnCallPagesRelay;

/// A page's run, whoever starts it.
const RUNS: &str = "OnCallDutyPolicyExecutionLog";

/// The most rows a chat reads of one kind (`LIMIT_PER_PROJECT`).
const MAX_ROWS: u32 = 10_000;

/// Who pages in a chat.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChatPages<'a> {
    pub(crate) reader: ChatReader<'a>,
    /// Which products the server has on.
    pub(crate) products: Option<&'a ServerProducts>,
    pub(crate) workspace: WorkspaceType,
    /// What sends the pages.
    pub(crate) on_call: &'a OnCallPagesRelay,
}

impl ChatPages<'_> {
    /// Whether the member may start an on-call run. Every page asks that, whatever it is about,
    /// so it is asked before anything else is read.
    pub(crate) async fn assert_may_start(&self) -> Result<(), ChatRefusal> {
        self.assert_may_create(RUNS, "page people").await
    }

    /// Whether the member may do all a page about `subject` asks: one about something new
    /// creates an alert.
    pub(crate) async fn assert_may_page(&self, subject: &PageSubject) -> Result<(), ChatRefusal> {
        match subject {
            PageSubject::Record(_) => Ok(()),
            PageSubject::New { .. } => {
                self.assert_may_create("Alert", "page people here, where a page creates an alert")
                    .await
            }
        }
    }

    /// Whether the member may create rows of the table, and the product it belongs to is on.
    async fn assert_may_create(&self, table_name: &str, action: &str) -> Result<(), ChatRefusal> {
        if let Some(products) = self.products {
            products
                .assert_record_table_is_on(table_name)
                .await
                .map_err(|error| ChatRefusal::Said(error.to_string()))?;
        }
        self.reader.assert_may_create(table_name, action)
    }

    /// The rows the member may read, by name. A kind they may not read has none.
    async fn rows(
        &self,
        table_name: &str,
        query: Row,
        select: &Value,
        limit: u32,
    ) -> Result<Vec<Row>, ChatRefusal> {
        let select = select.as_object().cloned().unwrap_or_default();
        let sort = Map::from_iter([("name".to_owned(), Value::from("ASC"))]);
        let sort = if select.contains_key("name") {
            sort
        } else {
            Map::new()
        };
        try_find_readable(
            self.reader.service,
            self.reader.member,
            table_name,
            query,
            &select,
            &sort,
            limit,
        )
        .await
        .map_err(|error| {
            tracing::warn!(%error, table_name, "Could not read what a page from a chat needs.");
            ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
        })
    }
}

/// "A", "A and B", "A, B and C".
pub(crate) fn join_names<T: AsRef<str>>(names: &[T]) -> String {
    match names.split_last() {
        None => String::new(),
        Some((only, [])) => only.as_ref().to_owned(),
        Some((last, before)) => {
            let before: Vec<&str> = before.iter().map(AsRef::as_ref).collect();
            format!("{} and {}", before.join(", "), last.as_ref())
        }
    }
}
