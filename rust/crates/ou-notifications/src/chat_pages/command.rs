//! From what somebody typed or submitted to what is paged: what every chat asks, in one order
//! (Node's `SlackPageActions` and `MicrosoftTeamsPage`).

use std::future::Future;

use uuid::Uuid;

use super::about::PageSubject;
use super::form::{is_ready, resolved_since, PageForm, SubmittedPage};
use super::people::{paged_names, targets_of, MentionedMember, NamedGroups, NamedPeople};
use super::text::PageText;
use super::ChatPages;
use crate::chat_answers::PressedRecord;
use crate::chat_members::{unreadable, ChatRecordKind, ChatRefusal, TRY_AGAIN_MESSAGE};
use crate::chat_reader::ChatReader;
use crate::chat_record_forms::Opened;
use crate::on_call_pages::{PageRecordKind, PageTargets, OBSERVERS_NEED_A_RECORD};

/// "Page Someone" in the menu of an incident's card, and the form it opened before that was the
/// command's.
pub(crate) const VIEW_PAGE_ABOUT_INCIDENT: &str = "ViewPageAboutIncident";
pub(crate) const SUBMIT_PAGE_ABOUT_INCIDENT: &str = "SubmitPageAboutIncident";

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

    /// The form that pages people about an incident, asked for on its card. Once the incident is
    /// resolved nobody is paged about it, which is said instead.
    pub(crate) async fn form_about_incident(
        &self,
        id: Uuid,
    ) -> Result<Opened<PageForm>, ChatRefusal> {
        self.assert_may_start().await?;
        let subject = self
            .about_record(Some((PageRecordKind::Incident, id)))
            .await?;
        if subject.record().is_some() {
            let (text, people, groups) = (
                PageText::default(),
                NamedPeople::default(),
                NamedGroups::default(),
            );
            let form = self.form(&text, &people, &groups, &subject).await?;
            return Ok(Opened::Form(form));
        }
        let ChatReader {
            pool,
            service,
            member,
            base_url,
            ..
        } = self.reader;
        let (project_id, kind) = (member.project_id, ChatRecordKind::Incident);
        let incident = PressedRecord::read(pool, base_url, project_id, kind, id)
            .await
            .map_err(|error| unreadable(&error))?;
        let late = match &incident {
            Some(incident) => incident
                .resolved(pool, service, "nobody was paged")
                .await
                .map_err(|error| unreadable(&error))?,
            None => None,
        };
        // Gone, or opened again, this very moment.
        late.map(Opened::Answer)
            .ok_or_else(|| ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned()))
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
