//! An incident declared in the channel OneUptime opened for an alert is declared from that alert
//! (Node's `WorkspaceIncidentFromAlert`): it starts from the alert's title and resources, and is
//! linked to it as one declared on the alert's page is.
//!
//! Nothing of the alert is trusted from a form that is sent: it names the alert, which is read
//! again as the member who sends it. One they may not link is not, and they are told why. A
//! private alert's incident is private, linked or not: what the form started from is never put
//! into an incident the whole project sees.

use ou_db_pg::record_privacy::ALERT;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{find_table, DatabaseRequestType, DbError};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use uuid::Uuid;

use super::resources::Resource;
use crate::chat_answers::{bold_link, ChatAnswer};
use crate::chat_members::{read_as_member, ChatRecordKind, ChatRefusal, TRY_AGAIN_MESSAGE};
use crate::chat_pages::{record_of_channel, record_of_value};
use crate::chat_reader::ChatReader;
use crate::on_call_pages::PageRecordKind;
use crate::record_channels::record::{dashboard_link, RecordFacts};

/// Why an alert is not linked when nobody knows.
const COULD_NOT_BE_READ: &str = "It could not be read just now.";

/// The open alert a form is declared from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeclaringAlert {
    id: Uuid,
    /// "**[Alert ALT-3](link)**"
    name: MarkdownText,
    pub(super) title: String,
    pub(super) is_private: bool,
    /// What it is linked to, of which the member may view.
    pub(crate) resources: Vec<Resource>,
    /// Why the member may not link it to an incident.
    refusal: Option<String>,
}

impl DeclaringAlert {
    /// What the form says of it, under its heading.
    pub(crate) fn line(&self) -> MarkdownText {
        let name = MarkdownArg::Markdown(&self.name);
        let privately = if self.is_private {
            " Like the alert, it will be private."
        } else {
            ""
        };
        match &self.refusal {
            Some(why) => FeedMarkdown::template(
                &["This incident will not be linked to ", ". ", privately],
                &[name, MarkdownArg::Text(why)],
            ),
            None => FeedMarkdown::template(
                &["This incident will be linked to ", &format!(".{privately}")],
                &[name],
            ),
        }
    }

    /// What the form carries of it: "alert:<id>".
    pub(crate) fn value(&self) -> String {
        format!("{}:{}", PageRecordKind::Alert.noun(), self.id)
    }
}

/// The alert a form carries; none for any other value.
pub(crate) fn alert_of_value(value: &str) -> Option<Uuid> {
    record_of_value(value).and_then(|(kind, id)| (kind == PageRecordKind::Alert).then_some(id))
}

/// The alert a sent form names, as the member who sent it reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AlertToLink {
    pub(super) id: Uuid,
    /// None for one they may not read.
    pub(super) name: Option<MarkdownText>,
    pub(super) is_private: bool,
    /// Why it is not linked.
    pub(super) refusal: Option<String>,
}

impl ChatReader<'_> {
    /// The open alert the channel is of; none for any other channel, a resolved alert's, and one
    /// the member may not read. A form opens either way.
    pub(super) async fn alert_of_channel(&self, channel_id: &str) -> Option<DeclaringAlert> {
        let channel_id = channel_id.trim();
        if channel_id.is_empty() {
            return None;
        }
        let owner = record_of_channel(self.pool, self.member.project_id, channel_id)
            .await
            .unwrap_or_else(|error| {
                tracing::debug!(%error, "Could not tell whose channel a form is opened in.");
                None
            });
        let id = owner.and_then(|(kind, id)| (kind == PageRecordKind::Alert).then_some(id))?;
        let (name, facts) = self
            .read_alert(id, "declare an incident from this alert")
            .await
            .ok()?;
        if facts.is_over {
            return None;
        }
        // The form says what will happen. A check that failed is no answer: it is made again.
        let refusal = self.refusal_to_link(id).await.unwrap_or_else(|error| {
            tracing::debug!(%error, "Could not tell whether an alert may be linked.");
            None
        });
        Some(DeclaringAlert {
            id,
            name,
            title: facts.title,
            is_private: facts.is_private,
            resources: self.resources_of_alert(id).await,
            refusal,
        })
    }

    /// What becomes of the alert a form names.
    pub(super) async fn alert_to_link(&self, id: Uuid) -> AlertToLink {
        let (name, facts) = match self.read_alert(id, "link this alert to an incident").await {
            Ok(read) => read,
            Err(refusal) => {
                let why = match refusal {
                    ChatRefusal::Said(why) => why,
                    ChatRefusal::NotConnected | ChatRefusal::Unavailable(_) => {
                        COULD_NOT_BE_READ.to_owned()
                    }
                };
                return AlertToLink {
                    id,
                    name: None,
                    is_private: self.is_private_alert(id).await,
                    refusal: Some(why),
                };
            }
        };
        let refusal = self.refusal_to_link(id).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not tell whether an alert may be linked.");
            Some(COULD_NOT_BE_READ.to_owned())
        });
        AlertToLink {
            id,
            name: Some(name),
            is_private: facts.is_private,
            refusal,
        }
    }

    /// An alert the member may read, with its name.
    async fn read_alert(
        &self,
        id: Uuid,
        action: &str,
    ) -> Result<(MarkdownText, RecordFacts), ChatRefusal> {
        read_as_member(
            self.service,
            self.pool,
            self.member,
            ChatRecordKind::Alert,
            id,
            &["title"],
            action,
        )
        .await?;
        let record = WorkspaceRecord::new(
            self.member.project_id.to_string(),
            WorkspaceEventType::Alert,
            id.to_string(),
        );
        let facts = RecordFacts::read(self.pool, &record).await;
        let facts = facts.map_err(|error| {
            tracing::warn!(%error, "Could not read an alert for a chat's form.");
            ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
        })?;
        let facts = facts.ok_or_else(|| ChatRefusal::Said("Alert not found".to_owned()))?;
        let link = self.base_url.map(|base| dashboard_link(base, &record));
        Ok((bold_link(&facts.display_name(), link.as_deref()), facts))
    }

    /// Why the member may not link the alert to a new incident; none when they may.
    async fn refusal_to_link(&self, id: Uuid) -> Result<Option<String>, DbError> {
        const LINKS: &str = "IncidentAlert";
        if self.assert_may_create(LINKS, "link alerts").is_err() {
            let why = "You do not have permission to link alerts to incidents in this project.";
            return Ok(Some(why.to_owned()));
        }
        let links = find_table(LINKS)
            .ok_or_else(|| DbError::Database(format!("{LINKS} is not in the schema")))?;
        let is_theirs = self
            .service
            .private_record_reached(
                links,
                DatabaseRequestType::Create,
                id,
                ALERT,
                &self.member.props,
            )
            .await?;
        Ok((!is_theirs).then(|| {
            "The alert is private, and none of your teams that own it may link it to an incident."
                .to_owned()
        }))
    }

    /// Whether an alert the member may not read is private: only to keep its incident private,
    /// never to tell them. One that cannot be read counts as private.
    async fn is_private_alert(&self, id: Uuid) -> bool {
        let found: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT COALESCE("isPrivate", FALSE) FROM "Alert"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(self.member.project_id)
        .fetch_optional(self.pool)
        .await;
        found.map_or(true, |is_private| is_private == Some(true))
    }
}

/// What the person who declared an incident is told of what they asked for and did not get; none
/// when they got it all. It names the incident, as it may be read away from the confirmation, and
/// opens with words: a card puts their mention before it.
pub(super) fn not_linked_answer(
    incident: &MarkdownText,
    resources: usize,
    alert: Option<&AlertToLink>,
) -> Option<ChatAnswer> {
    let mut subject =
        FeedMarkdown::template(&["The incident ", ""], &[MarkdownArg::Markdown(incident)]);
    let mut lines = Vec::new();
    if resources > 0 {
        let why = if resources == 1 {
            " is not linked to 1 resource you picked: it was deleted or archived, or you may no longer view it.".to_owned()
        } else {
            format!(" is not linked to {resources} resources you picked: they were deleted or archived, or you may no longer view them.")
        };
        lines.push(FeedMarkdown::template(
            &["", &why],
            &[MarkdownArg::Markdown(&subject)],
        ));
        subject = FeedMarkdown::template(&["It"], &[]);
    }
    if let Some((alert, why)) = alert.and_then(|alert| Some((alert, alert.refusal.as_deref()?))) {
        let channels = FeedMarkdown::template(&["this channel's alert"], &[]);
        let either = if lines.is_empty() { ". " } else { " either. " };
        let privately = if alert.is_private {
            " Like the alert, it is private."
        } else {
            ""
        };
        lines.push(FeedMarkdown::template(
            &["", " is not linked to ", either, privately],
            &[
                MarkdownArg::Markdown(&subject),
                MarkdownArg::Markdown(alert.name.as_ref().unwrap_or(&channels)),
                MarkdownArg::Text(why.trim()),
            ],
        ));
    }
    if lines.is_empty() {
        return None;
    }
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    Some(ChatAnswer::of(FeedMarkdown::join(&lines, "\n\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name() -> MarkdownText {
        bold_link("Alert ALT-3", Some("https://ou.example.com/a"))
    }

    #[test]
    fn a_form_says_what_becomes_of_its_alert() {
        let id = Uuid::from_u128(3);
        let alert = DeclaringAlert {
            id,
            name: name(),
            title: "Checkout is down".to_owned(),
            is_private: false,
            resources: Vec::new(),
            refusal: None,
        };
        assert_eq!(
            alert.line().as_str(),
            "This incident will be linked to **[Alert ALT-3](https://ou.example.com/a)**."
        );
        assert_eq!(alert_of_value(&alert.value()), Some(id));
        assert_eq!(alert_of_value(&format!("incident:{id}")), None);
        let private = DeclaringAlert {
            is_private: true,
            refusal: Some("You may not.".to_owned()),
            ..alert
        };
        assert_eq!(
            private.line().as_str(),
            "This incident will not be linked to **[Alert ALT-3](https://ou.example.com/a)**. You may not. Like the alert, it will be private."
        );
    }

    #[test]
    fn what_was_not_linked_is_told_with_why() {
        let incident = bold_link("INC-43", None);
        let alert = AlertToLink {
            id: Uuid::from_u128(3),
            name: Some(name()),
            is_private: true,
            refusal: Some("You may not.".to_owned()),
        };
        let told = |resources: usize, alert: Option<&AlertToLink>| {
            not_linked_answer(&incident, resources, alert).map(|answer| answer.markdown)
        };
        assert_eq!(
            told(2, Some(&alert)).as_deref(),
            Some("The incident **INC-43** is not linked to 2 resources you picked: they were deleted or archived, or you may no longer view them.\n\nIt is not linked to **[Alert ALT-3](https://ou.example.com/a)** either. You may not. Like the alert, it is private.")
        );
        let unread = AlertToLink {
            name: None,
            is_private: false,
            ..alert.clone()
        };
        assert_eq!(
            told(0, Some(&unread)).as_deref(),
            Some("The incident **INC-43** is not linked to this channel's alert. You may not.")
        );
        assert_eq!(
            told(1, None).as_deref(),
            Some("The incident **INC-43** is not linked to 1 resource you picked: it was deleted or archived, or you may no longer view it.")
        );
        let linked = AlertToLink {
            refusal: None,
            ..alert
        };
        assert_eq!(told(0, Some(&linked)), None);
    }
}
