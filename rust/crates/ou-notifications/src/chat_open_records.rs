//! What is open right now, as the member asking may see it (Node's `WorkspaceOpenRecords`): the
//! lists typed to the bot in Microsoft Teams, and those of the Home in both chats.
//!
//! > 🚨 **Open incidents**
//! > - **INC-12** Checkout is down · Critical · Identified · since Oct 8 at 5:15 PM
//!
//! Titles, severities and states are text, never Markdown.

use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::chat_answers::{bold_link, ChatAnswer};
use crate::chat_members::find_if_allowed;
use crate::chat_reader::{moment_of, name_of, number_of, one_line, text_of, ChatReader, Row};
use crate::workspace_message_time::date_and_time;

/// How many records a list shows. It links to the rest.
pub(crate) const MAX_RECORDS: usize = 10;

/// How many of them a notification names.
const MAX_NAMED: usize = 3;

/// A longer title is cut: the record's page has it all.
const MAX_TITLE_LENGTH: usize = 120;

/// The project's states of incidents that are open: before the first one that is resolved.
const OPEN_INCIDENT_STATES: &str = r#"
    SELECT "_id" FROM "IncidentState" AS "state"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" IS NOT TRUE
      AND NOT EXISTS (
          SELECT 1 FROM "IncidentState" AS "resolved"
          WHERE "resolved"."projectId" = $1 AND "resolved"."deletedAt" IS NULL
            AND "resolved"."isResolvedState" AND "resolved"."order" <= "state"."order")"#;

const OPEN_ALERT_STATES: &str = r#"
    SELECT "_id" FROM "AlertState" AS "state"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" IS NOT TRUE
      AND NOT EXISTS (
          SELECT 1 FROM "AlertState" AS "resolved"
          WHERE "resolved"."projectId" = $1 AND "resolved"."deletedAt" IS NULL
            AND "resolved"."isResolvedState" AND "resolved"."order" <= "state"."order")"#;

/// The states of maintenance that waits for its start, or is in progress: the project's own
/// states count as the built-in one they stand after (Node's `ScheduledMaintenanceStart`).
const MAINTENANCE_STATES: &str = r#"
    WITH "first" AS (
        SELECT MIN("order") FILTER (WHERE "isScheduledState") AS "waiting",
               MIN("order") FILTER (WHERE "isOngoingState") AS "ongoing",
               LEAST(MIN("order") FILTER (WHERE "isEndedState"),
                     MIN("order") FILTER (WHERE "isResolvedState")) AS "over"
        FROM "ScheduledMaintenanceState" WHERE "projectId" = $1 AND "deletedAt" IS NULL)
    SELECT "_id" FROM "ScheduledMaintenanceState", "first"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL AND $2 = CASE
        WHEN "isOngoingState" THEN 'ongoing'
        WHEN "isEndedState" OR "isResolvedState" THEN 'over'
        WHEN "isScheduledState" THEN 'waiting'
        WHEN "order" >= "over" THEN 'over'
        WHEN "order" >= "ongoing" THEN 'ongoing'
        WHEN "order" >= "waiting" THEN 'waiting'
        ELSE 'draft' END"#;

/// The lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenKind {
    Incidents,
    Alerts,
    UpcomingMaintenance,
    OngoingMaintenance,
}

struct Words {
    emoji: &'static str,
    title: &'static str,
    /// Nothing open is good news for incidents and alerts.
    empty_emoji: &'static str,
    empty: &'static str,
    /// The link to the list, before the product's name.
    see_all: &'static str,
    /// A list cut short, before how many it shows.
    shown: &'static str,
    /// The list's page in the Dashboard: only what is open, where there is such a page, and all of
    /// it, whatever filters its reader left there (`RememberedFilters.ts`).
    page: &'static str,
}

/// Where the records of a list are kept.
struct Source {
    table: &'static str,
    /// The column of a record's number.
    number: &'static str,
    state: &'static str,
    severity: Option<&'static str>,
    /// What the list is ordered by, and which way.
    order: (&'static str, &'static str),
    /// A record's page in the Dashboard.
    page: &'static str,
}

impl OpenKind {
    const fn words(self) -> Words {
        match self {
            Self::Incidents => Words {
                emoji: "🚨",
                title: "Open incidents",
                empty_emoji: "✅",
                empty: "No open incidents.",
                see_all: "See every open incident in",
                shown: "Showing the newest",
                page: "incidents/unresolved?filters=none",
            },
            Self::Alerts => Words {
                emoji: "⚠️",
                title: "Open alerts",
                empty_emoji: "✅",
                empty: "No open alerts.",
                see_all: "See every open alert in",
                shown: "Showing the newest",
                page: "alerts/unresolved?filters=none",
            },
            Self::UpcomingMaintenance => Words {
                emoji: "🛠️",
                title: "Scheduled maintenance coming up",
                empty_emoji: "🛠️",
                empty: "No scheduled maintenance coming up.",
                see_all: "See every maintenance event in",
                shown: "Showing the next",
                page: "scheduled-maintenance-events",
            },
            Self::OngoingMaintenance => Words {
                emoji: "🔧",
                title: "Maintenance in progress",
                empty_emoji: "🔧",
                empty: "No maintenance in progress.",
                see_all: "See every ongoing maintenance event in",
                shown: "Showing the newest",
                page: "scheduled-maintenance-events/ongoing",
            },
        }
    }

    /// What a refused read names.
    const fn noun(self) -> &'static str {
        match self {
            Self::Incidents => "incidents",
            Self::Alerts => "alerts",
            Self::UpcomingMaintenance | Self::OngoingMaintenance => "maintenance events",
        }
    }

    const fn source(self) -> Source {
        match self {
            Self::Incidents => Source {
                table: "Incident",
                number: "incidentNumber",
                state: "currentIncidentState",
                severity: Some("incidentSeverity"),
                order: ("declaredAt", "DESC"),
                page: "incidents",
            },
            Self::Alerts => Source {
                table: "Alert",
                number: "alertNumber",
                state: "currentAlertState",
                severity: Some("alertSeverity"),
                order: ("createdAt", "DESC"),
                page: "alerts",
            },
            Self::UpcomingMaintenance | Self::OngoingMaintenance => Source {
                table: "ScheduledMaintenance",
                number: "scheduledMaintenanceNumber",
                state: "currentScheduledMaintenanceState",
                severity: None,
                order: match self {
                    Self::UpcomingMaintenance => ("startsAt", "ASC"),
                    _ => ("startsAt", "DESC"),
                },
                page: "scheduled-maintenance-events",
            },
        }
    }

    /// "🚨 **Open incidents**"
    pub(crate) fn title(self) -> MarkdownText {
        let words = self.words();
        FeedMarkdown::template(&[&format!("{} **{}**", words.emoji, words.title)], &[])
    }

    /// "✅ **No open incidents.**"
    pub(crate) fn empty(self) -> MarkdownText {
        let words = self.words();
        FeedMarkdown::template(
            &[&format!("{} **{}**", words.empty_emoji, words.empty)],
            &[],
        )
    }

    /// What a member who may not read them is told.
    fn refusal(self) -> ChatAnswer {
        ChatAnswer::plain(&format!(
            "You do not have permission to see the {} in this project. Ask a Project Admin for access to them.",
            self.noun()
        ))
    }
}

/// A record of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenRecord {
    /// "INC-12"
    number: String,
    title: String,
    link: Option<String>,
    severity: Option<String>,
    state: Option<String>,
    /// Since when it is open; for maintenance, when it starts.
    starts_at: Option<DateTime<Utc>>,
    /// When maintenance ends.
    ends_at: Option<DateTime<Utc>>,
}

/// The first records of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenRecords {
    kind: OpenKind,
    records: Vec<OpenRecord>,
    /// More are open.
    is_cut: bool,
    /// The list's page in the Dashboard.
    link: Option<String>,
}

impl ChatReader<'_> {
    /// The open records the member may read, at most `limit`: the newest, or the next to start.
    /// None when they may not read that kind at all.
    pub(crate) async fn open_records(
        &self,
        kind: OpenKind,
        limit: usize,
    ) -> Result<Option<OpenRecords>, DbError> {
        // Which states are open is the project's set-up, not for the member to be allowed.
        let project_id = self.member.project_id;
        let states = match kind {
            OpenKind::Incidents => sqlx::query_scalar(OPEN_INCIDENT_STATES).bind(project_id),
            OpenKind::Alerts => sqlx::query_scalar(OPEN_ALERT_STATES).bind(project_id),
            OpenKind::UpcomingMaintenance => sqlx::query_scalar(MAINTENANCE_STATES)
                .bind(project_id)
                .bind("waiting"),
            OpenKind::OngoingMaintenance => sqlx::query_scalar(MAINTENANCE_STATES)
                .bind(project_id)
                .bind("ongoing"),
        };
        let states: Vec<Uuid> = states
            .fetch_all(self.pool)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;

        let source = kind.source();
        let states = json!({ "_type": "Includes", "value": states });
        let query = Row::from_iter([(format!("{}Id", source.state), states)]);
        let (column, direction) = source.order;
        let sort = Row::from_iter([(column.to_owned(), Value::from(direction))]);
        let mut select = Row::new();
        for column in ["_id", "title", source.number, column] {
            select.insert(column.to_owned(), Value::Bool(true));
        }
        select.insert(format!("{}WithPrefix", source.number), Value::Bool(true));
        for relation in [Some(source.state), source.severity].into_iter().flatten() {
            select.insert(relation.to_owned(), json!({ "name": true }));
        }
        if source.severity.is_none() {
            select.insert("endsAt".to_owned(), Value::Bool(true));
        }
        let rows = find_if_allowed(
            self.service,
            self.member,
            source.table,
            query,
            &select,
            &sort,
            u32::try_from(limit + 1).unwrap_or(u32::MAX),
        )
        .await?;
        Ok(rows.map(|rows| OpenRecords {
            kind,
            is_cut: rows.len() > limit,
            records: rows
                .iter()
                .take(limit)
                .map(|row| self.open_record(kind, &source, row))
                .collect(),
            link: self.page(kind.words().page),
        }))
    }

    fn open_record(&self, kind: OpenKind, source: &Source, row: &Row) -> OpenRecord {
        let title = one_line(text_of(row, "title").unwrap_or_default(), MAX_TITLE_LENGTH);
        // All that is still to come is scheduled.
        let state = match kind {
            OpenKind::UpcomingMaintenance => None,
            _ => name_of(row, source.state),
        };
        OpenRecord {
            number: number_of(row, source.number),
            title: if title.is_empty() {
                "Untitled".to_owned()
            } else {
                title
            },
            link: text_of(row, "_id").and_then(|id| self.page(&format!("{}/{id}", source.page))),
            severity: source
                .severity
                .and_then(|severity| name_of(row, severity))
                .map(str::to_owned),
            state: state.map(str::to_owned),
            starts_at: moment_of(row, source.order.0),
            ends_at: moment_of(row, "endsAt"),
        }
    }

    /// A list as an answer.
    pub(crate) async fn open_records_answer(&self, kind: OpenKind) -> Result<ChatAnswer, DbError> {
        let list = self.open_records(kind, MAX_RECORDS).await?;
        Ok(list.map_or_else(|| kind.refusal(), |list| list.answer(self.product_name)))
    }
}

impl OpenRecords {
    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether more are open.
    pub(crate) fn is_cut(&self) -> bool {
        self.is_cut
    }

    fn answer(&self, product_name: &str) -> ChatAnswer {
        if self.records.is_empty() {
            return ChatAnswer {
                markdown: self.kind.empty().into_string(),
                text: self.kind.words().empty.to_owned(),
            };
        }
        let markdown = FeedMarkdown::join(
            &[
                MarkdownArg::Markdown(&self.kind.title()),
                MarkdownArg::Markdown(&self.lines(product_name)),
            ],
            "\n",
        );
        ChatAnswer {
            markdown: markdown.into_string(),
            text: self.notification(),
        }
    }

    /// A line for each record, and the link to the rest.
    pub(crate) fn lines(&self, product_name: &str) -> MarkdownText {
        let mut lines: Vec<MarkdownText> = self
            .records
            .iter()
            .map(|record| {
                let line = record.line(self.kind);
                FeedMarkdown::template(&["- ", ""], &[MarkdownArg::Markdown(&line)])
            })
            .collect();
        if let Some(footer) = self.footer(product_name) {
            // A line right after a list is read as part of its last item.
            lines.extend([MarkdownText::default(), footer]);
        }
        let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&lines, "\n")
    }

    fn footer(&self, product_name: &str) -> Option<MarkdownText> {
        let words = self.kind.words();
        let see_all = format!("{} {product_name}", words.see_all);
        let shown = format!("{} {}. ", words.shown, self.records.len());
        let before = if self.is_cut { shown.as_str() } else { "" };
        match &self.link {
            Some(link) => Some(FeedMarkdown::template(
                &[&format!("{before}["), "](", ")"],
                &[MarkdownArg::Text(&see_all), MarkdownArg::Text(link)],
            )),
            None if self.is_cut => Some(FeedMarkdown::template(
                &[before, "."],
                &[MarkdownArg::Text(&see_all)],
            )),
            None => None,
        }
    }

    /// "Open incidents: INC-12 Checkout is down, INC-11 Slow search and 1 more"
    fn notification(&self) -> String {
        let named: Vec<String> = self
            .records
            .iter()
            .take(MAX_NAMED)
            .map(|record| format!("{} {}", record.number, record.title))
            .collect();
        let more = self.records.len() - named.len();
        let tail = if self.is_cut {
            " and more".to_owned()
        } else if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        format!("{}: {}{tail}", self.kind.words().title, named.join(", "))
    }
}

impl OpenRecord {
    /// "**[INC-12](link)** Checkout is down · Critical · Identified · since Oct 8 at 5:15 PM"
    fn line(&self, kind: OpenKind) -> MarkdownText {
        let number = bold_link(&self.number, self.link.as_deref());
        let name = FeedMarkdown::template(
            &["", " ", ""],
            &[
                MarkdownArg::Markdown(&number),
                MarkdownArg::Text(&self.title),
            ],
        );
        let when = self.when(kind);
        let mut parts = vec![MarkdownArg::Markdown(&name)];
        let words = [self.severity.as_deref(), self.state.as_deref()];
        parts.extend(words.into_iter().flatten().map(MarkdownArg::Text));
        parts.extend(when.as_ref().map(MarkdownArg::Markdown));
        FeedMarkdown::join(&parts, " · ")
    }

    fn when(&self, kind: OpenKind) -> Option<MarkdownText> {
        let said = |word: &str, at: DateTime<Utc>| {
            FeedMarkdown::template(
                &[&format!("{word} "), ""],
                &[MarkdownArg::Markdown(&date_and_time(at))],
            )
        };
        match kind {
            OpenKind::Incidents | OpenKind::Alerts => Some(said("since", self.starts_at?)),
            OpenKind::OngoingMaintenance => Some(said("until", self.ends_at?)),
            OpenKind::UpcomingMaintenance => {
                let from = said("from", self.starts_at?);
                let Some(ends_at) = self.ends_at else {
                    return Some(from);
                };
                let to = said("to", ends_at);
                Some(FeedMarkdown::join(
                    &[MarkdownArg::Markdown(&from), MarkdownArg::Markdown(&to)],
                    " ",
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(number: &str, title: &str) -> OpenRecord {
        OpenRecord {
            number: number.to_owned(),
            title: title.to_owned(),
            link: None,
            severity: Some("Critical".to_owned()),
            state: Some("Identified".to_owned()),
            starts_at: DateTime::from_timestamp(1_791_479_700, 0),
            ends_at: None,
        }
    }

    fn list(kind: OpenKind, records: Vec<OpenRecord>) -> OpenRecords {
        OpenRecords {
            kind,
            records,
            is_cut: false,
            link: None,
        }
    }

    const MOMENT: &str = "{{DATE(2026-10-08T17:15:00Z, SHORT)}} at {{TIME(2026-10-08T17:15:00Z)}}";

    /// "See every open incident" opens every one, whatever filters its reader left on that list.
    #[test]
    fn the_link_to_a_list_opens_all_of_it() {
        for kind in [OpenKind::Incidents, OpenKind::Alerts] {
            let page = kind.words().page;
            assert!(page.ends_with("/unresolved?filters=none"), "{page}");
        }
    }

    #[test]
    fn a_list_says_what_is_open_since_when() {
        let linked = OpenRecord {
            link: Some("https://ou.test/12".to_owned()),
            ..record("INC-12", "Checkout is *down*")
        };
        let mut incidents = list(OpenKind::Incidents, vec![linked, record("INC-11", "Slow")]);
        let answer = incidents.answer("OneUptime");
        assert_eq!(
            answer.markdown,
            format!(
                "🚨 **Open incidents**\n- **[INC-12](https://ou.test/12)** Checkout is \\*down\\* · Critical · Identified · since {MOMENT}\n- **INC-11** Slow · Critical · Identified · since {MOMENT}"
            )
        );
        assert_eq!(
            answer.text,
            "Open incidents: INC-12 Checkout is *down*, INC-11 Slow"
        );

        incidents.link = Some("https://ou.test/list".to_owned());
        let ends_with = |list: &OpenRecords, end: &str| {
            let markdown = list.answer("Acme Ops").markdown;
            assert!(markdown.ends_with(end), "{markdown}");
        };
        ends_with(
            &incidents,
            "\n\n[See every open incident in Acme Ops](https://ou.test/list)",
        );
        incidents.is_cut = true;
        ends_with(
            &incidents,
            "\n\nShowing the newest 2. [See every open incident in Acme Ops](https://ou.test/list)",
        );
        incidents.link = None;
        ends_with(
            &incidents,
            "\n\nShowing the newest 2. See every open incident in Acme Ops.",
        );
    }

    #[test]
    fn maintenance_says_when_it_starts_and_ends() {
        let event = OpenRecord {
            severity: None,
            state: None,
            ends_at: DateTime::from_timestamp(1_791_479_700, 0),
            ..record("SM-3", "Upgrade")
        };
        let line = |kind: OpenKind, event: &OpenRecord| event.line(kind).into_string();
        assert_eq!(
            line(OpenKind::UpcomingMaintenance, &event),
            format!("**SM-3** Upgrade · from {MOMENT} to {MOMENT}")
        );
        assert_eq!(
            line(OpenKind::OngoingMaintenance, &event),
            format!("**SM-3** Upgrade · until {MOMENT}")
        );
        let no_end = OpenRecord {
            ends_at: None,
            ..event
        };
        assert_eq!(
            line(OpenKind::UpcomingMaintenance, &no_end),
            format!("**SM-3** Upgrade · from {MOMENT}")
        );
        assert_eq!(
            line(OpenKind::OngoingMaintenance, &no_end),
            "**SM-3** Upgrade"
        );
    }

    #[test]
    fn a_notification_names_the_first_three() {
        let records = |count: usize| {
            (0..count)
                .map(|number| record(&format!("AL-{number}"), "Slow"))
                .collect::<Vec<_>>()
        };
        let mut alerts = list(OpenKind::Alerts, records(5));
        assert_eq!(
            alerts.notification(),
            "Open alerts: AL-0 Slow, AL-1 Slow, AL-2 Slow and 2 more"
        );
        alerts.is_cut = true;
        assert_eq!(
            alerts.notification(),
            "Open alerts: AL-0 Slow, AL-1 Slow, AL-2 Slow and more"
        );
        let none = list(OpenKind::Alerts, Vec::new()).answer("OneUptime");
        assert_eq!(none.markdown, "✅ **No open alerts.**");
        assert_eq!(none.text, "No open alerts.");
        assert_eq!(
            OpenKind::OngoingMaintenance.refusal().text,
            "You do not have permission to see the maintenance events in this project. Ask a Project Admin for access to them."
        );
    }
}
