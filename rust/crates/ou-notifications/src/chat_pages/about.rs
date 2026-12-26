//! What a page asked for in a chat is about (Node's `WorkspacePageAbout`): in the channel
//! OneUptime opened for an incident or an alert, that record; anywhere else something new, for
//! which the page creates an alert.

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use super::ChatPages;
use crate::chat_members::{read_as_member, ChatRecordKind, ChatRefusal, TRY_AGAIN_MESSAGE};
use crate::on_call_pages::PageRecordKind;
use crate::record_channels::record::{dashboard_link, RecordFacts};

/// The open incident or alert a page is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PagedRecord {
    pub(crate) kind: PageRecordKind,
    pub(crate) id: Uuid,
    /// "Incident INC-18".
    pub(crate) label: String,
    /// "INC-18", or "#18" without a prefix. Empty for a record without a number.
    pub(crate) number: String,
    pub(crate) title: String,
    /// Its page in the Dashboard, when the server knows its own address.
    pub(crate) link: Option<String>,
}

/// What a page is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageSubject {
    Record(Box<PagedRecord>),
    /// Something new. `resolved` names the record of the channel or the form when it is
    /// resolved, so there is nothing left to page about it.
    New {
        resolved: Option<String>,
    },
}

impl PageSubject {
    pub(crate) const NEW: Self = Self::New { resolved: None };

    /// The open record, when the page is about one.
    pub(crate) fn record(&self) -> Option<&PagedRecord> {
        match self {
            Self::Record(record) => Some(record),
            Self::New { .. } => None,
        }
    }

    /// What a form carries of it, for its submission to read again: "incident:<id>",
    /// "alert:<id>", or nothing for something new.
    pub(crate) fn value(&self) -> String {
        self.record().map_or_else(String::new, |record| {
            format!("{}:{}", record.kind.noun(), record.id)
        })
    }

    /// "about Incident INC-18", "about a new alert".
    pub(crate) fn words(&self) -> String {
        match self.record() {
            Some(record) => format!("about {}", record.label),
            None => "about a new alert".to_owned(),
        }
    }

    /// What the form says under its message: where the message goes.
    pub(crate) fn message_hint(&self) -> String {
        match self {
            Self::Record(record) => {
                format!("The people you page see it with {}.", record.label)
            }
            Self::New {
                resolved: Some(label),
            } => format!(
                "{label} is resolved, so the people you page get this as the title of a new alert."
            ),
            Self::New { resolved: None } => {
                "The people you page get this as the title of a new alert.".to_owned()
            }
        }
    }
}

/// A form's value, read back; none for something new, and for a value no form of OneUptime's
/// writes.
pub(crate) fn record_of_value(value: &str) -> Option<(PageRecordKind, Uuid)> {
    let (kind, id) = value.trim().split_once(':')?;
    let kind = match kind {
        "incident" => PageRecordKind::Incident,
        "alert" => PageRecordKind::Alert,
        _ => return None,
    };
    Some((kind, Uuid::try_parse(id.trim()).ok()?))
}

impl PagedRecord {
    /// What a form about it opens with: "🚨 **INC-18** Checkout is down", the number linked.
    pub(crate) fn heading(&self) -> MarkdownText {
        let title = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = MarkdownArg::Text(&title);
        if self.number.is_empty() {
            return FeedMarkdown::template(&["🚨 ", ""], &[title]);
        }
        let number = bold_link(&self.number, self.link.as_deref());
        FeedMarkdown::template(&["🚨 ", " ", ""], &[MarkdownArg::Markdown(&number), title]).trim()
    }
}

/// "**[Incident INC-18](link)**", or "**Incident INC-18**" without a link.
pub(super) fn bold_link(label: &str, link: Option<&str>) -> MarkdownText {
    let label = MarkdownArg::Text(label);
    match link {
        Some(link) => {
            FeedMarkdown::template(&["**[", "](", ")**"], &[label, MarkdownArg::Text(link)])
        }
        None => FeedMarkdown::template(&["**", "**"], &[label]),
    }
}

/// The newest incident or alert the channel was opened for. Which channels are a record's own is
/// OneUptime's to know: nothing of the record is told from this.
async fn record_of_channel(
    pool: &PgPool,
    project_id: Uuid,
    channel_id: &str,
) -> Result<Option<(PageRecordKind, Uuid)>, sqlx::Error> {
    let found: Option<(bool, Uuid)> = sqlx::query_as(
        r#"SELECT "isIncident", "id" FROM (
               (SELECT TRUE AS "isIncident", "_id" AS "id", "createdAt" FROM "Incident"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                  AND "postUpdatesToWorkspaceChannels" @> $2
                ORDER BY "createdAt" DESC LIMIT 1)
               UNION ALL
               (SELECT FALSE, "_id", "createdAt" FROM "Alert"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                  AND "postUpdatesToWorkspaceChannels" @> $2
                ORDER BY "createdAt" DESC LIMIT 1)
           ) AS "record"
           ORDER BY "createdAt" DESC, "isIncident" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(json!([{ "id": channel_id }]))
    .fetch_optional(pool)
    .await?;
    Ok(found.map(|(is_incident, id)| {
        let kind = if is_incident {
            PageRecordKind::Incident
        } else {
            PageRecordKind::Alert
        };
        (kind, id)
    }))
}

/// A read that failed: the member is asked to try again, the cause logged.
pub(super) fn unreadable(error: &sqlx::Error) -> ChatRefusal {
    tracing::warn!(error = %error, "Could not read what a page from a chat needs.");
    ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
}

impl ChatPages<'_> {
    /// What a page asked for in `channel_id` is about, read as the member. Refused when the
    /// channel is the own channel of a record they may not read: a page there would be about it.
    pub(crate) async fn about_channel(&self, channel_id: &str) -> Result<PageSubject, ChatRefusal> {
        let channel_id = channel_id.trim();
        if channel_id.is_empty() {
            return Ok(PageSubject::NEW);
        }
        let record = record_of_channel(self.pool, self.member.project_id, channel_id)
            .await
            .map_err(|error| unreadable(&error))?;
        self.about_record(record).await
    }

    /// What a form's value says its page is about, read again as the member who submits it.
    pub(crate) async fn about_value(&self, value: &str) -> Result<PageSubject, ChatRefusal> {
        self.about_record(record_of_value(value)).await
    }

    async fn about_record(
        &self,
        record: Option<(PageRecordKind, Uuid)>,
    ) -> Result<PageSubject, ChatRefusal> {
        let Some((kind, id)) = record else {
            return Ok(PageSubject::NEW);
        };
        let (chat_kind, event_type) = match kind {
            PageRecordKind::Incident => (ChatRecordKind::Incident, WorkspaceEventType::Incident),
            PageRecordKind::Alert => (ChatRecordKind::Alert, WorkspaceEventType::Alert),
        };
        let action = format!("page someone about this {}", kind.noun());
        read_as_member(
            self.service,
            self.pool,
            self.member,
            chat_kind,
            id,
            &["title"],
            &action,
        )
        .await?;
        let record = WorkspaceRecord::new(
            self.member.project_id.to_string(),
            event_type,
            id.to_string(),
        );
        let facts = RecordFacts::read(self.pool, &record)
            .await
            .map_err(|error| unreadable(&error))?;
        let Some(facts) = facts else {
            return Ok(PageSubject::NEW);
        };
        let label = facts.display_name();
        if facts.is_over {
            return Ok(PageSubject::New {
                resolved: Some(label),
            });
        }
        Ok(PageSubject::Record(Box::new(PagedRecord {
            kind,
            id,
            label,
            number: facts.number_text(),
            title: facts.title,
            link: self.base_url.map(|base| dashboard_link(base, &record)),
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(number: &str, title: &str, link: Option<&str>) -> PagedRecord {
        PagedRecord {
            kind: PageRecordKind::Incident,
            id: Uuid::from_u128(18),
            label: format!("Incident {number}"),
            number: number.to_owned(),
            title: title.to_owned(),
            link: link.map(str::to_owned),
        }
    }

    #[test]
    fn a_form_carries_what_its_page_is_about() {
        let record = record("INC-18", "Checkout is down", None);
        let id = record.id;
        let subject = PageSubject::Record(Box::new(record));
        assert_eq!(subject.value(), format!("incident:{id}"));
        assert_eq!(
            record_of_value(&subject.value()),
            Some((PageRecordKind::Incident, id))
        );
        assert_eq!(
            record_of_value(&format!(" alert: {id} ")),
            Some((PageRecordKind::Alert, id))
        );
        for value in [
            "",
            "incident",
            "incident:x",
            "team:x",
            &format!("team:{id}"),
        ] {
            assert_eq!(record_of_value(value), None, "{value}");
        }
        assert_eq!(PageSubject::NEW.value(), "");
    }

    #[test]
    fn a_page_says_what_it_is_about() {
        let subject = PageSubject::Record(Box::new(record("INC-18", "Down", None)));
        assert_eq!(subject.words(), "about Incident INC-18");
        assert_eq!(
            subject.message_hint(),
            "The people you page see it with Incident INC-18."
        );
        let resolved = PageSubject::New {
            resolved: Some("Alert #4".to_owned()),
        };
        assert_eq!(resolved.words(), "about a new alert");
        assert_eq!(
            resolved.message_hint(),
            "Alert #4 is resolved, so the people you page get this as the title of a new alert."
        );
        assert_eq!(
            PageSubject::NEW.message_hint(),
            "The people you page get this as the title of a new alert."
        );
    }

    #[test]
    fn a_form_about_a_record_opens_with_it() {
        let heading = |record: PagedRecord| record.heading().into_string();
        assert_eq!(
            heading(record(
                "INC-18",
                " Checkout\n is *down* ",
                Some("https://ou.test/18")
            )),
            r"🚨 **[INC-18](https://ou.test/18)** Checkout is \*down\*"
        );
        assert_eq!(heading(record("#18", "", None)), "🚨 **#18**");
        assert_eq!(
            heading(record("", "Checkout is down", None)),
            "🚨 Checkout is down"
        );
    }
}
