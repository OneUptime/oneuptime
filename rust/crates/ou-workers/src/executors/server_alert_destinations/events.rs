//! Server alert destination event types and webhook/PagerDuty/Opsgenie/chat payloads.

use super::*;
use crate::executors::finding_alerts::{
    finding_path, FindingAlertChange, FindingAlertItem, FindingAlertMessage, ServerAlertSubject,
    HEALTH_OVERVIEW_PATH,
};
use crate::executors::support::ExecutorDeps;
use chrono::{DateTime, Utc};
use ou_admin::health_history::iso;
use ou_admin::status_health::InstallationHealthLevel;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};

// ============================================================================
// The events
// ============================================================================

/// What an event says happened (`ServerAlertDestinationEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationEventType {
    /// It opened.
    Opened,
    /// It is still open, a day on.
    Reminder,
    /// It cleared.
    Cleared,
    /// A test from the Outage Notifications card.
    Test,
}

impl DestinationEventType {
    /// Its name, as the events say it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Reminder => "reminder",
            Self::Cleared => "cleared",
            Self::Test => "test",
        }
    }
}

/// One event a destination is told (`ServerAlertDestinationEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationEvent {
    /// What happened.
    pub event: DestinationEventType,
    /// What it is about: a finding's key, `outage:<subject>`, or a test's.
    pub finding_key: String,
    /// How much it asks.
    pub level: InstallationHealthLevel,
    /// Its title.
    pub title: String,
    /// What is wrong.
    pub words: String,
    /// What to do.
    pub fix: String,
    /// The Admin Dashboard page it is seen on.
    pub admin_url: String,
    /// Its guide.
    pub guide_url: Option<String>,
    /// This server's name.
    pub server: String,
    /// When it was told.
    pub at: String,
    /// When what it tells of began.
    pub opened_at: Option<String>,
}

/// Where the events link to (`ServerAlertDestinationLinks`): this server's
/// address, and whether its Enterprise pages are drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationLinks {
    /// `HTTP_PROTOCOL://HOST`.
    pub origin: String,
    /// The Enterprise Edition runs.
    pub is_enterprise_edition: bool,
}

impl DestinationLinks {
    /// This server's links (`ServerAlertLinks.getDestinationLinks`).
    pub fn of(deps: &ExecutorDeps) -> Self {
        Self {
            origin: crate::executors::finding_alerts::server_url(deps, ""),
            is_enterprise_edition: deps.is_enterprise_edition,
        }
    }

    /// A path of this server, as a URL (`ServerAlertLinks.getUrl`).
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }

    /// OneUptime Health's address.
    pub fn health_url(&self) -> String {
        self.url(HEALTH_OVERVIEW_PATH)
    }

    /// The page a finding's alert opens.
    pub fn finding_url(&self, item: &FindingAlertItem) -> String {
        let id = if item.finding_id.is_empty() {
            &item.finding_key
        } else {
            &item.finding_id
        };
        self.url(&finding_path(
            id,
            item.admin_path.as_deref(),
            self.is_enterprise_edition,
        ))
    }
}

/// Text cut to `max_length` characters, ending with "…" when it was cut (`cut`).
pub(super) fn cut(text: &str, max_length: usize) -> String {
    if text.chars().count() <= max_length {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max_length.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// The events of a message about OneUptime Health's findings, one a
/// finding (`ServerAlertDestinationEvents.fromFindingMessage`).
pub fn from_finding_message(
    message: &FindingAlertMessage,
    server: &str,
    links: &DestinationLinks,
    now: DateTime<Utc>,
) -> Vec<DestinationEvent> {
    let event = match message.change {
        FindingAlertChange::Cleared => DestinationEventType::Cleared,
        FindingAlertChange::StillOpen => DestinationEventType::Reminder,
        FindingAlertChange::Opened => DestinationEventType::Opened,
    };
    message
        .items
        .iter()
        .map(|item| DestinationEvent {
            event,
            finding_key: item.finding_key.clone(),
            level: item.level,
            title: item.title.clone(),
            words: item.sentence.clone(),
            fix: item.fix.clone(),
            admin_url: links.finding_url(item),
            guide_url: item
                .guide_path
                .as_deref()
                .filter(|path| !path.is_empty())
                .map(|path| links.url(path)),
            server: server.to_string(),
            at: iso(now),
            opened_at: [item.since.as_str(), item.opened_at.as_str()]
                .into_iter()
                .find(|at| !at.is_empty())
                .map(str::to_string),
        })
        .collect()
}

/// What the key of an outage of one of the server's own subjects begins with; the key of a finding
/// of OneUptime Health does not.
pub const OUTAGE_KEY_PREFIX: &str = "outage:";

/// What an outage of one of the server's own subjects is keyed by at a
/// destination (`getOutageEventKey`).
pub fn outage_event_key(subject: ServerAlertSubject) -> String {
    format!("{OUTAGE_KEY_PREFIX}{}", subject.name())
}

/// The event a message about one of the server's own subjects is
/// (`ServerAlertDestinationEvents.fromSubjectMessage`): opened, a reminder,
/// or cleared, in the message's words.
pub fn from_subject_message(
    message: &SubjectEventMessage<'_>,
    server: &str,
    links: &DestinationLinks,
    now: DateTime<Utc>,
) -> DestinationEvent {
    let event = if message.is_working {
        DestinationEventType::Cleared
    } else if message.is_reminder {
        DestinationEventType::Reminder
    } else {
        DestinationEventType::Opened
    };
    DestinationEvent {
        event,
        finding_key: outage_event_key(message.subject),
        level: InstallationHealthLevel::Fix,
        title: message.title.to_string(),
        words: message.body.to_string(),
        fix: String::new(),
        admin_url: links.health_url(),
        guide_url: None,
        server: server.to_string(),
        at: iso(now),
        opened_at: message.since.map(str::to_string),
    }
}

/// A message about one of the server's own subjects, as a destination is told it.
#[derive(Debug, Clone, Copy)]
pub struct SubjectEventMessage<'a> {
    /// What it is about.
    pub subject: ServerAlertSubject,
    /// It works again, or is not there any more.
    pub is_working: bool,
    /// It fails still, a day on.
    pub is_reminder: bool,
    /// Since when master admins were first told it fails.
    pub since: Option<&'a str>,
    /// Its title.
    pub title: &'a str,
    /// Its words.
    pub body: &'a str,
}

/// The event a destination's test sends (`getTestEvent`).
pub fn test_event(server: &str, links: &DestinationLinks, now: DateTime<Utc>) -> DestinationEvent {
    DestinationEvent {
        event: DestinationEventType::Test,
        finding_key: format!("test-{}", now.timestamp_millis()),
        level: InstallationHealthLevel::Warn,
        title: format!("{TEST_TITLE} on {server}"),
        words: TEST_WORDS.to_string(),
        fix: String::new(),
        admin_url: links.health_url(),
        guide_url: None,
        server: server.to_string(),
        at: iso(now),
        opened_at: Some(iso(now)),
    }
}

pub(super) fn level_name(level: InstallationHealthLevel) -> &'static str {
    match level {
        InstallationHealthLevel::Fix => "fix",
        InstallationHealthLevel::Warn => "warn",
        InstallationHealthLevel::Info => "info",
    }
}

/// What a webhook is posted (`toWebhookPayload`).
pub fn webhook_payload(event: &DestinationEvent) -> Value {
    json!({
        "event": event.event.name(),
        "findingKey": event.finding_key,
        "level": level_name(event.level),
        "title": event.title,
        "words": event.words,
        "fix": event.fix,
        "adminUrl": event.admin_url,
        "guideUrl": event.guide_url,
        "server": event.server,
        "at": event.at,
        "openedAt": event.opened_at,
    })
}

/// The event a webhook's `X-OneUptime-Event` names (`getWebhookEventType`).
pub fn webhook_event_type(event: &DestinationEvent) -> String {
    format!("server-alert.{}", event.event.name())
}

/// What PagerDuty and Opsgenie know an event's incident by (`getDedupKey`).
pub fn dedup_key(event: &DestinationEvent) -> String {
    format!("oneuptime:{}:{}", event.server, event.finding_key)
}

/// Whether the event opens (or keeps open) what it tells of (`isOpening`).
pub fn is_opening(event: &DestinationEvent) -> bool {
    event.event != DestinationEventType::Cleared
}

/// The event's links: OneUptime Health, and its guide.
pub(super) fn event_links(event: &DestinationEvent) -> Vec<(String, &'static str)> {
    let mut links = vec![(event.admin_url.clone(), "Open in OneUptime Health")];
    if let Some(guide_url) = &event.guide_url {
        links.push((guide_url.clone(), "Read the guide"));
    }
    links
}

/// What PagerDuty's Events API is posted (`toPagerDuty`).
pub fn pagerduty_body(event: &DestinationEvent, routing_key: &str, resolve: bool) -> Value {
    let dedup_key = dedup_key(event);
    if resolve {
        return json!({
            "routing_key": routing_key,
            "event_action": "resolve",
            "dedup_key": dedup_key,
        });
    }
    let severity = if event.event == DestinationEventType::Test {
        "info"
    } else if event.level == InstallationHealthLevel::Fix {
        "critical"
    } else {
        "warning"
    };
    json!({
        "routing_key": routing_key,
        "event_action": "trigger",
        "dedup_key": dedup_key,
        "payload": {
            "summary": cut(&format!("{} ({})", event.title, event.server), PAGERDUTY_SUMMARY_MAX_LENGTH),
            "source": event.server,
            "severity": severity,
            "component": "OneUptime",
            "class": event.finding_key,
            "custom_details": {
                "words": event.words,
                "fix": event.fix,
                "adminUrl": event.admin_url,
                "guideUrl": event.guide_url,
                "openedAt": event.opened_at,
            },
        },
        "client": "OneUptime",
        "client_url": event.admin_url,
        "links": event_links(event)
            .into_iter()
            .map(|(href, text)| json!({"href": href, "text": text}))
            .collect::<Vec<_>>(),
    })
}

/// What Opsgenie knows an event's alert by (`getOpsgenieAlias`).
pub fn opsgenie_alias(event: &DestinationEvent) -> String {
    cut(&dedup_key(event), OPSGENIE_ALIAS_MAX_LENGTH)
}

/// The event in words, with no Markdown (`toPlainDescription`).
pub(super) fn plain_description(event: &DestinationEvent) -> String {
    let mut lines = vec![event.words.clone()];
    if !event.fix.is_empty() {
        lines.push(format!("What to do: {}", event.fix));
    }
    for (href, text) in event_links(event) {
        lines.push(format!("{text}: {href}"));
    }
    lines.join("\n\n")
}

/// What Opsgenie is posted to open an alert (`toOpsgenieCreate`).
pub fn opsgenie_create(event: &DestinationEvent) -> Value {
    let priority = if event.event == DestinationEventType::Test {
        "P5"
    } else if event.level == InstallationHealthLevel::Fix {
        "P1"
    } else {
        "P3"
    };
    let mut details = Map::new();
    details.insert("findingKey".to_string(), json!(event.finding_key));
    details.insert("adminUrl".to_string(), json!(event.admin_url));
    if let Some(guide_url) = &event.guide_url {
        details.insert("guideUrl".to_string(), json!(guide_url));
    }
    json!({
        "message": cut(&event.title, OPSGENIE_MESSAGE_MAX_LENGTH),
        "alias": opsgenie_alias(event),
        "description": cut(&plain_description(event), OPSGENIE_DESCRIPTION_MAX_LENGTH),
        "priority": priority,
        "source": format!("OneUptime ({})", event.server),
        "entity": event.server,
        "tags": [ONEUPTIME_SERVER_ALERT_LABEL],
        "details": details,
    })
}

/// What Opsgenie is posted to close an alert (`toOpsgenieClose`).
pub fn opsgenie_close(event: &DestinationEvent) -> Value {
    json!({
        "source": format!("OneUptime ({})", event.server),
        "note": if event.event == DestinationEventType::Test {
            "Test over.".to_string()
        } else {
            format!("Cleared: {}", cut(&event.title, OPSGENIE_MESSAGE_MAX_LENGTH))
        },
    })
}

/// The title of the alert a OneUptime project is opened (`toAlertTitle`).
pub fn alert_title(event: &DestinationEvent) -> String {
    cut(
        &format!("{} ({})", event.title, event.server),
        ALERT_TITLE_MAX_LENGTH,
    )
}

/// The event's links as Markdown, apart (`getLinkLine`).
pub(super) fn link_line(event: &DestinationEvent) -> MarkdownText {
    let links: Vec<MarkdownText> = event_links(event)
        .iter()
        .map(|(href, text)| FeedMarkdown::link(MarkdownArg::Text(text), href))
        .collect();
    let items: Vec<MarkdownArg<'_>> = links.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&items, " · ")
}

/// The description of the alert a OneUptime project is opened (`toAlertDescription`).
pub fn alert_description(event: &DestinationEvent) -> String {
    let mut lines: Vec<MarkdownText> = vec![FeedMarkdown::builder().text(&event.words).build()];
    if !event.fix.is_empty() {
        lines.push(
            FeedMarkdown::builder()
                .lit("**What to do:** ")
                .text(&event.fix)
                .build(),
        );
    }
    lines.push(link_line(event));
    lines
        .iter()
        .map(MarkdownText::as_str)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One chat message of every event (`toChatMarkdown`): the title, each
/// thing in a line, and OneUptime Health's link.
pub fn chat_markdown(title: &str, events: &[DestinationEvent], health_url: &str) -> String {
    let mut lines: Vec<MarkdownText> = vec![FeedMarkdown::builder()
        .lit("**")
        .text(title)
        .lit("**")
        .build()];
    for event in events {
        let thing = if event.fix.is_empty() {
            FeedMarkdown::builder()
                .lit("**")
                .text(&event.title)
                .lit("**: ")
                .text(&event.words)
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("**")
                .text(&event.title)
                .lit("**: ")
                .text(&event.words)
                .lit(" ")
                .text(&event.fix)
                .build()
        };
        if event.guide_url.is_some() || event.admin_url != health_url {
            let links = link_line(event);
            lines.push(
                FeedMarkdown::builder()
                    .markdown(&thing)
                    .lit(" ")
                    .markdown(&links)
                    .build(),
            );
        } else {
            lines.push(thing);
        }
    }
    lines.push(FeedMarkdown::link(
        MarkdownArg::Text("Open OneUptime Health"),
        health_url,
    ));
    lines
        .iter()
        .map(MarkdownText::as_str)
        .collect::<Vec<_>>()
        .join("\n\n")
}
