//! What `incident` asks for in a chat (Node's `WorkspaceIncidentActions` and
//! `WorkspaceIncidentNumberWord`): the incident of a number, "42", "#42" or "INC-42"; with nothing
//! after it, the incident whose own channel it is typed in; and else the form that declares one,
//! with what follows as its title.

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::DbError;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};

use crate::chat_answers::{bold_link, ChatAnswer};
use crate::chat_commands::{one_line_title, ChatCommand, CommandStyle};
use crate::chat_members::{find_if_allowed, try_find_readable};
use crate::chat_pages::record_of_channel;
use crate::chat_reader::{id_of, moment_of, name_of, number_of, text_of, ChatReader, Row};
use crate::on_call_pages::PageRecordKind;
use crate::record_channels::{card, card_lines};
use crate::workspace_bot_posts::PostBlock;
use crate::workspace_message_time::date_and_time;

/// The longest word that names an incident.
const MAX_WORD_LENGTH: usize = 40;

/// The most digits of its number.
const MAX_DIGITS: usize = 9;

/// A word that ends with a number: "42", "#42", "INC-42".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NumberWord<'a> {
    /// As typed.
    word: &'a str,
    number: i64,
    /// Whether it is nothing but a number. "INC-42" names a prefix, and "IPv6" is a title.
    is_plain: bool,
}

impl<'a> NumberWord<'a> {
    fn read(text: &'a str) -> Option<Self> {
        let word = text.trim();
        if word.len() > MAX_WORD_LENGTH || word.contains(char::is_whitespace) {
            return None;
        }
        let prefix = word.trim_end_matches(|letter: char| letter.is_ascii_digit());
        let digits = word.strip_prefix(prefix)?;
        if digits.len() > MAX_DIGITS {
            return None;
        }
        Some(Self {
            word,
            number: digits.parse().ok()?,
            is_plain: matches!(prefix, "" | "#"),
        })
    }

    /// Whether it names the incident, which has its number.
    fn names(&self, incident: &Row) -> bool {
        self.is_plain
            || text_of(incident, "incidentNumberWithPrefix")
                .is_some_and(|number| number.to_lowercase() == self.word.to_lowercase())
    }
}

/// Whether what follows `incident` is a word that may name one, and no title.
pub(crate) fn names_an_incident(typed: &str) -> bool {
    NumberWord::read(typed).is_some()
}

/// What `incident` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AskedIncident {
    Card(IncidentCard),
    /// No incident of that number, or none they may read.
    NotFound(ChatAnswer),
    /// The form that declares one, with its title.
    Form(String),
}

/// An incident as a chat shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IncidentCard {
    pub(crate) blocks: Vec<PostBlock>,
    /// The same for a notification: "INC-42 Checkout is down".
    pub(crate) text: String,
}

impl ChatReader<'_> {
    /// Reads what was typed after `incident` in `channel_id`.
    pub(crate) async fn asked_incident(
        &self,
        typed: &str,
        channel_id: &str,
        style: CommandStyle<'_>,
    ) -> Result<AskedIncident, DbError> {
        if let Some(word) = NumberWord::read(typed) {
            let query = Row::from_iter([("incidentNumber".to_owned(), json!(word.number))]);
            let incident = self.find_incident(query).await?;
            if let Some(incident) = incident.filter(|incident| word.names(incident)) {
                let card = self.card_of_incident(&incident, style, false).await?;
                return Ok(AskedIncident::Card(card));
            }
            if word.is_plain {
                return Ok(AskedIncident::NotFound(not_found(word.word, style)));
            }
        } else if typed.trim().is_empty() {
            if let Some(incident) = self.incident_of_channel(channel_id).await? {
                let card = self.card_of_incident(&incident, style, true).await?;
                return Ok(AskedIncident::Card(card));
            }
        }
        Ok(AskedIncident::Form(one_line_title(typed)))
    }

    /// The incident a channel was opened for, if the member may read it. The form opens instead
    /// where that cannot be told.
    async fn incident_of_channel(&self, channel_id: &str) -> Result<Option<Row>, DbError> {
        let channel_id = channel_id.trim();
        if channel_id.is_empty() {
            return Ok(None);
        }
        let owner = record_of_channel(self.pool, self.member.project_id, channel_id)
            .await
            .unwrap_or_else(|error| {
                tracing::debug!(%error, "Could not tell whose channel a command came from.");
                None
            });
        let Some((PageRecordKind::Incident, id)) = owner else {
            return Ok(None);
        };
        self.find_incident(Row::from_iter([("_id".to_owned(), json!(id))]))
            .await
    }

    /// An incident the member may read.
    async fn find_incident(&self, query: Row) -> Result<Option<Row>, DbError> {
        let mut select: Row = [
            "_id",
            "title",
            "incidentNumber",
            "incidentNumberWithPrefix",
            "declaredAt",
        ]
        .into_iter()
        .map(|column| (column.to_owned(), Value::Bool(true)))
        .collect();
        for relation in ["currentIncidentState", "incidentSeverity"] {
            select.insert(relation.to_owned(), json!({ "name": true }));
        }
        let newest = Row::from_iter([("declaredAt".to_owned(), Value::from("DESC"))]);
        let found = try_find_readable(
            self.service,
            self.member,
            "Incident",
            query,
            &select,
            &newest,
            1,
        );
        Ok(found.await?.into_iter().next())
    }

    /// The incident with its buttons:
    ///
    /// > 🚨 **INC-42** · **Checkout is down**
    /// > Severity: Critical · State: Identified · Declared today at 5:15 PM
    /// > 👤 Incident Commander: **Ana Lee**
    ///
    /// In its own channel it says how to declare another one, in the chat's words.
    async fn card_of_incident(
        &self,
        incident: &Row,
        style: CommandStyle<'_>,
        is_in_its_channel: bool,
    ) -> Result<IncidentCard, DbError> {
        let id = id_of(incident)
            .ok_or_else(|| DbError::Database("An incident was read without its id.".to_owned()))?;
        let record = WorkspaceRecord::new(
            self.member.project_id.to_string(),
            WorkspaceEventType::Incident,
            id.to_string(),
        );
        let number = number_of(incident, "incidentNumber");
        let title = one_line_title(text_of(incident, "title").unwrap_or_default());
        let link = self.page(&format!("incidents/{id}"));
        let mut blocks = vec![PostBlock::Markdown(
            heading(&number, &title, link.as_deref()).into_string(),
        )];
        blocks.extend(facts(incident).map(|facts| PostBlock::Markdown(facts.into_string())));
        blocks.extend(self.roles_of(&record).await.map(PostBlock::Markdown));
        let unread = |error: sqlx::Error| DbError::Database(error.to_string());
        let state = card::read_state(self.pool, &record).await.map_err(unread)?;
        let mut buttons = card::buttons(
            style.workspace_type(),
            &record,
            &state.unwrap_or_default(),
            self.base_url.unwrap_or_default(),
        );
        // A page of a server that does not know its address opens nothing.
        buttons.retain(|button| button.url.is_none() || self.base_url.is_some());
        blocks.push(PostBlock::Buttons(buttons));
        if is_in_its_channel {
            let how = how_to_declare("To declare a new incident instead", style);
            blocks.push(PostBlock::Context(how.into_string()));
        }
        Ok(IncidentCard {
            blocks,
            text: format!("{number} {title}").trim().to_owned(),
        })
    }

    /// Who holds which role on the incident; none when the member may not read that.
    async fn roles_of(&self, incident: &WorkspaceRecord) -> Option<String> {
        let one = find_if_allowed(
            self.service,
            self.member,
            "IncidentMember",
            Row::from_iter([("incidentId".to_owned(), json!(incident.id))]),
            &Row::from_iter([("_id".to_owned(), Value::Bool(true))]),
            &Row::from_iter([("createdAt".to_owned(), Value::from("ASC"))]),
            1,
        )
        .await;
        if !one.is_ok_and(|one| one.is_some_and(|one| !one.is_empty())) {
            return None;
        }
        card_lines::roles(self.pool, self.service, incident).await
    }
}

/// "🚨 **INC-42** · **Checkout is down**", its number a link.
fn heading(number: &str, title: &str, link: Option<&str>) -> MarkdownText {
    let number = bold_link(number, link);
    let number = MarkdownArg::Markdown(&number);
    if title.is_empty() {
        FeedMarkdown::template(&["🚨 ", ""], &[number])
    } else {
        FeedMarkdown::template(&["🚨 ", " · **", "**"], &[number, MarkdownArg::Text(title)])
    }
}

/// "Severity: Critical · State: Identified · Declared today at 5:15 PM": each when it has one.
fn facts(incident: &Row) -> Option<MarkdownText> {
    let declared = moment_of(incident, "declaredAt").map(date_and_time);
    let severity = name_of(incident, "incidentSeverity");
    let state = name_of(incident, "currentIncidentState");
    let parts: Vec<MarkdownText> = [
        severity.map(|name| ("Severity: ", MarkdownArg::Text(name))),
        state.map(|name| ("State: ", MarkdownArg::Text(name))),
        declared
            .as_ref()
            .map(|at| ("Declared ", MarkdownArg::Markdown(at))),
    ]
    .into_iter()
    .flatten()
    .map(|(label, value)| FeedMarkdown::template(&[label, ""], &[value]))
    .collect();
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    (!parts.is_empty()).then(|| FeedMarkdown::join(&parts, " · "))
}

/// "To declare a new incident, type **incident** followed by its title."
fn how_to_declare(so_that: &str, style: CommandStyle<'_>) -> MarkdownText {
    let does = match style {
        CommandStyle::Slack(_) => "run",
        CommandStyle::MicrosoftTeams => "type",
    };
    let command = style.typed(&style.usage(ChatCommand::Incident.name()));
    FeedMarkdown::template(
        &["", ", ", " ", " followed by its title."],
        &[
            MarkdownArg::Text(so_that),
            MarkdownArg::Text(does),
            MarkdownArg::Markdown(&command),
        ],
    )
}

/// What a number no incident they may read has is answered with.
fn not_found(word: &str, style: CommandStyle<'_>) -> ChatAnswer {
    let how = how_to_declare("To declare a new incident", style);
    ChatAnswer {
        markdown: FeedMarkdown::template(
            &[
                "🔍 There is no incident ",
                " in this project, or you do not have access to it. ",
                "",
            ],
            &[MarkdownArg::Text(word), MarkdownArg::Markdown(&how)],
        )
        .into_string(),
        text: format!("There is no incident {word} in this project"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_that_ends_with_a_number_may_name_an_incident() {
        for (text, number, is_plain) in [
            ("42", 42, true),
            (" #42 ", 42, true),
            ("007", 7, true),
            ("INC-42", 42, false),
            ("IPv6", 6, false),
            ("999999999", 999_999_999, true),
        ] {
            let word = NumberWord::read(text);
            let read = word.map(|word| (word.word, word.number, word.is_plain));
            assert_eq!(read, Some((text.trim(), number, is_plain)), "{text}");
        }
        for title in [
            "",
            "#",
            "Checkout is down",
            "500 errors",
            "INC-",
            "1234567890",
            "42a",
            "incident-of-a-very-long-name-that-ends-with-42",
        ] {
            assert_eq!(NumberWord::read(title), None, "{title}");
        }
    }

    #[test]
    fn a_number_with_a_prefix_names_only_the_incident_that_has_it() {
        let incident = Row::from_iter([("incidentNumberWithPrefix".to_owned(), json!("INC-42"))]);
        for (typed, names) in [
            ("42", true),
            ("#42", true),
            ("inc-42", true),
            ("ALT-42", false),
            ("IPv42", false),
        ] {
            let word = NumberWord::read(typed);
            assert_eq!(
                word.map(|word| word.names(&incident)),
                Some(names),
                "{typed}"
            );
        }
        let unnamed = Row::from_iter([("incidentNumber".to_owned(), json!(42))]);
        let word = NumberWord::read("INC-42");
        assert_eq!(word.map(|word| word.names(&unnamed)), Some(false));
    }

    #[test]
    fn a_card_says_what_the_incident_has() {
        let link = "https://ou.test/dashboard/p/incidents/i";
        assert_eq!(
            heading("INC-42", "Checkout *is* down", Some(link)).as_str(),
            "🚨 **[INC-42](https://ou.test/dashboard/p/incidents/i)** · **Checkout \\*is\\* down**"
        );
        assert_eq!(heading("#42", "", None).as_str(), "🚨 **\\#42**");

        let incident = Row::from_iter([
            ("incidentSeverity".to_owned(), json!({ "name": "Critical" })),
            (
                "currentIncidentState".to_owned(),
                json!({ "name": "Identified" }),
            ),
        ]);
        assert_eq!(
            facts(&incident).map(MarkdownText::into_string).as_deref(),
            Some("Severity: Critical · State: Identified")
        );
        assert_eq!(facts(&Row::new()), None);
    }

    #[test]
    fn a_number_nobody_has_is_answered_in_the_chats_words() {
        assert_eq!(
            not_found("42", CommandStyle::MicrosoftTeams).markdown,
            "🔍 There is no incident 42 in this project, or you do not have access to it. To declare a new incident, type **incident** followed by its title."
        );
        assert_eq!(
            how_to_declare(
                "To declare a new incident instead",
                CommandStyle::Slack("/oneuptime")
            )
            .as_str(),
            "To declare a new incident instead, run `/oneuptime incident` followed by its title."
        );
    }
}
