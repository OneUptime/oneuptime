//! Whether status page subscribers hear of an incident that was just declared in a chat, and
//! which pages', as the chat's confirmation says it (Node's
//! `WorkspaceIncidentSubscriberNotification.getConfirmationLine`).
//!
//! They hear of it a moment later, from the job that tells them.

use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{Map, Value};
use sqlx::PgPool;

use super::{Audience, Exclusion, Reach, SubscriberCounts};
use crate::chat_members::ChatMember;
use crate::chat_reader::id_of;
use crate::workspace_channel_members::join_names;

/// How many status pages the line names before it counts the rest.
const MAX_NAMED: usize = 5;

const BOX_OFF: &str = "Notify Status Page Subscribers was off. To tell them later, post a public note in OneUptime with Notify Status Page Subscribers ticked.";
const COULD_NOT_TELL: &str = "Could not work out which status page subscribers will be notified.";

/// The line for `incident`, as it was created. The member reads the names of the status pages
/// they may read, and how many others there are.
pub(crate) async fn subscribers_told(
    pool: &PgPool,
    service: &PgService,
    member: &ChatMember,
    incident: &Map<String, Value>,
) -> MarkdownText {
    let switch = |column: &str| incident.get(column).and_then(Value::as_bool);
    if switch("isPrivate") == Some(true) {
        return not_told("the incident is private.");
    }
    if switch("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated") == Some(false) {
        return not_told(BOX_OFF);
    }
    let Some(incident_id) = id_of(incident) else {
        return FeedMarkdown::template(&[COULD_NOT_TELL], &[]);
    };
    let (project_id, props) = (member.project_id, &member.props);
    let audience = async {
        let reach = Reach::of_incident(pool, service, project_id, props, incident_id).await?;
        Audience::of(&reach, pool, service, project_id, props).await
    };
    match audience.await {
        Ok((audience, _)) => audience.in_words(),
        Err(error) => {
            tracing::warn!(%error, "Could not tell whom an incident declared in a chat reaches.");
            FeedMarkdown::template(&[COULD_NOT_TELL], &[])
        }
    }
}

fn not_told(why: &str) -> MarkdownText {
    FeedMarkdown::template(
        &["Status page subscribers were not notified: ", ""],
        &[MarkdownArg::Text(why)],
    )
}

impl SubscriberCounts {
    const fn is_anybody(self) -> bool {
        self.email + self.sms + self.slack + self.microsoft_teams + self.webhook > 0
    }
}

impl Exclusion {
    /// The reason, as "Not notified" gives it in the Dashboard.
    const fn in_words(self) -> &'static str {
        match self {
            Self::OutsideIncidentScope => "not one of the pages this incident is limited to",
            Self::OnlyShowsScopedIncidents => "only shows incidents limited to it",
            Self::NotificationsOff => "does not send notifications to its subscribers",
            Self::HidesIncidents => "does not show incidents",
        }
    }
}

impl Audience {
    fn in_words(&self) -> MarkdownText {
        if self.is_hidden_from_status_pages {
            return not_told("the incident is hidden from status pages.");
        }
        let told = self
            .status_pages
            .iter()
            .filter(|page| page.subscriber_counts.is_anybody())
            .map(|page| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&page.name)]));
        let mut told = capped(told.collect());
        if self.hidden_status_page_count > 0 {
            let more = if told.is_empty() { "" } else { "more " };
            told.push(counted(
                self.hidden_status_page_count,
                more,
                " you do not have access to",
            ));
        }
        if !told.is_empty() {
            return FeedMarkdown::template(
                &["Status page subscribers will be notified: ", "."],
                &[MarkdownArg::Markdown(&join_names(&told))],
            );
        }
        if !self.has_monitors {
            return not_told("the incident has no monitors, so no status page shows it.");
        }
        let without_subscribers = self
            .status_pages
            .iter()
            .map(|page| (&page.name, "no subscribers yet"));
        let left_out = self
            .excluded_status_pages
            .iter()
            .map(|page| (&page.name, page.reason.in_words()));
        // Only of an incident limited to status pages, which no chat declares.
        let not_listing = self
            .selected_status_pages_not_listing_monitors
            .iter()
            .map(|page| (&page.name, "lists none of these monitors"));
        let pages = without_subscribers
            .chain(left_out)
            .chain(not_listing)
            .map(|(name, why)| {
                FeedMarkdown::template(
                    &["**", "** (", ")"],
                    &[MarkdownArg::Text(name), MarkdownArg::Text(why)],
                )
            });
        let pages = capped(pages.collect());
        if pages.is_empty() {
            return not_told("no status page shows this incident's monitors.");
        }
        FeedMarkdown::template(
            &["Status page subscribers were not notified: ", "."],
            &[MarkdownArg::Markdown(&join_names(&pages))],
        )
    }
}

/// The first of them, and how many more there are. One past the cap is named too: "1 more status
/// page" would hide just that name.
fn capped(mut pages: Vec<MarkdownText>) -> Vec<MarkdownText> {
    if pages.len() > MAX_NAMED + 1 {
        let more = pages.len() - MAX_NAMED;
        pages.truncate(MAX_NAMED);
        pages.push(counted(more, "more ", ""));
    }
    pages
}

/// "3 more status pages"
fn counted(count: usize, more: &str, which: &str) -> MarkdownText {
    let pages = if count == 1 {
        "status page"
    } else {
        "status pages"
    };
    FeedMarkdown::template(&[&format!("{count} {more}{pages}{which}")], &[])
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::super::{ExcludedPage, ToldPage};
    use super::*;

    fn told(name: &str, email: i64) -> ToldPage {
        ToldPage {
            status_page_id: Uuid::nil(),
            name: name.to_owned(),
            subscriber_counts: SubscriberCounts {
                email,
                ..SubscriberCounts::default()
            },
        }
    }

    fn audience(status_pages: Vec<ToldPage>, hidden: usize) -> Audience {
        Audience {
            has_monitors: true,
            is_scoped: false,
            is_hidden_from_status_pages: false,
            status_pages,
            hidden_status_page_count: hidden,
            excluded_status_pages: Vec::new(),
            selected_status_pages_not_listing_monitors: Vec::new(),
            is_shown: true,
        }
    }

    #[test]
    fn the_pages_whose_subscribers_hear_of_it_are_named() {
        let many = |count: u8| {
            (0..count)
                .map(|page| told(&format!("P{page}"), 1))
                .collect()
        };
        for (audience, said) in [
            (
                audience(vec![told("Web*", 3), told("Quiet", 0)], 0),
                "Status page subscribers will be notified: **Web\\***.",
            ),
            (
                audience(vec![told("Web", 3)], 2),
                "Status page subscribers will be notified: **Web** and 2 more status pages you do not have access to.",
            ),
            (
                audience(Vec::new(), 1),
                "Status page subscribers will be notified: 1 status page you do not have access to.",
            ),
            (
                audience(many(6), 0),
                "Status page subscribers will be notified: **P0**, **P1**, **P2**, **P3**, **P4** and **P5**.",
            ),
            (
                audience(many(8), 1),
                "Status page subscribers will be notified: **P0**, **P1**, **P2**, **P3**, **P4**, 3 more status pages and 1 more status page you do not have access to.",
            ),
        ] {
            assert_eq!(audience.in_words().as_str(), said);
        }
    }

    #[test]
    fn why_nobody_hears_of_it_is_said() {
        let mut quiet = audience(vec![told("Web", 0)], 0);
        quiet.excluded_status_pages = vec![ExcludedPage {
            status_page_id: Uuid::nil(),
            name: "Partners".to_owned(),
            reason: Exclusion::NotificationsOff,
        }];
        let hidden = Audience {
            is_hidden_from_status_pages: true,
            ..audience(vec![told("Web", 3)], 0)
        };
        let on_no_monitor = Audience {
            has_monitors: false,
            ..audience(Vec::new(), 0)
        };
        for (audience, why) in [
            (quiet, "**Web** (no subscribers yet) and **Partners** (does not send notifications to its subscribers)."),
            (hidden, "the incident is hidden from status pages."),
            (on_no_monitor, "the incident has no monitors, so no status page shows it."),
            (audience(Vec::new(), 0), "no status page shows this incident's monitors."),
        ] {
            assert_eq!(
                audience.in_words().as_str(),
                format!("Status page subscribers were not notified: {why}")
            );
        }
    }
}
