//! From what somebody typed or submitted to what is paged: what every chat asks, in one order
//! (Node's `SlackPageActions` and `MicrosoftTeamsPage`).

use std::future::Future;

use super::about::PageSubject;
use super::form::{is_ready, resolved_since, PageForm, SubmittedPage};
use super::people::{paged_names, targets_of, MentionedMember};
use super::text::PageText;
use super::ChatPages;
use crate::chat_members::ChatRefusal;
use crate::on_call_pages::{PageTargets, OBSERVERS_NEED_A_RECORD};

/// What a command to page comes to.
#[derive(Debug)]
pub(crate) enum PageAsked {
    /// It says all it takes, and pages at once.
    Page {
        subject: PageSubject,
        targets: PageTargets,
        /// Whom it pages, as they are named in the chat.
        names: Vec<String>,
    },
    /// The form asks for what is missing.
    Form(PageForm),
}

impl ChatPages<'_> {
    /// Reads a command typed in `channel_id`. `mentioned` tells who the people it mentions are,
    /// and is asked only once the member may page.
    pub(crate) async fn asked(
        &self,
        text: &PageText,
        channel_id: &str,
        mentioned: impl Future<Output = Result<Vec<MentionedMember>, ChatRefusal>>,
    ) -> Result<PageAsked, ChatRefusal> {
        self.assert_may_start().await?;
        let subject = self.about_channel(channel_id).await?;
        if text.as_observers && subject.record().is_none() {
            return Err(ChatRefusal::Said(OBSERVERS_NEED_A_RECORD.to_owned()));
        }
        self.assert_may_page(&subject).await?;
        let (people, groups) = tokio::try_join!(
            async { self.people(&mentioned.await?).await },
            self.groups(&text.groups),
        )?;
        if !is_ready(text, &people, &groups, &subject) {
            let form = self.form(text, &people, &groups, &subject).await?;
            return Ok(PageAsked::Form(form));
        }
        Ok(PageAsked::Page {
            targets: targets_of(&people, &groups),
            names: paged_names(&people, &groups),
            subject,
        })
    }

    /// What a submitted form pages about, read again as whoever submitted it.
    pub(crate) async fn subject_of(
        &self,
        submitted: &SubmittedPage,
    ) -> Result<PageSubject, ChatRefusal> {
        self.assert_may_start().await?;
        let subject = self.about_value(&submitted.value).await?;
        if submitted.is_about_a_record() && subject.record().is_none() {
            return Err(ChatRefusal::Said(resolved_since(&subject)));
        }
        self.assert_may_page(&subject).await?;
        Ok(subject)
    }
}
