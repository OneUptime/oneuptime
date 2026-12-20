//! Telling people what a scheduled hunt found (Node's `SecurityHuntNotifications`):
//! `SecurityHunts:SendNotification`.
//!
//! A scheduled run that finds events ([`super::scheduler`]) queues one job; the job tells the
//! people the hunt names and the members of the teams it names, each through their own
//! notification settings for [`EVENT_SECURITY_HUNT_FOUND`] - email, SMS, call, push, WhatsApp,
//! Telegram, Slack and Microsoft Teams messages, webhooks - as they chose.
//!
//! Only people who can read the project's hunts and its security events are told: a hunt's
//! findings are security data. What they are told is the hunt, how many events its run found,
//! and when those events arrived, with the way to them - the hunt's page on that window, which
//! reads the events as whoever opens it. No event's own words travel in a message.
//!
//! The same is posted to the Slack and Microsoft Teams channels of every Security Hunt rule the
//! hunt matches, whether or not any person was told. A hunt gets no channel of its own.

use super::hunt::{
    count_filter_values, is_scheduled, read_filters, run_arrival, run_event_time_range,
    SecurityHuntRunWindow,
};
use super::scheduler::SECURITY_EVENT_TABLE;
use crate::security_data_hooks::common::{enqueue, holds_any_of, table, worker_job};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessage, WorkspaceRecord};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::cloud_cost_report::is_project_member;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::workspace_message_time;
use ou_schema_ir::find_ch_table;
use ou_workers::node_dates::{dates_in_timezones, prefers_twelve_hour};
use ou_workers::owner_words::{PUSH_DATA_VAR, PUSH_REQUIRE_INTERACTION_VAR, PUSH_TAG_VAR};
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use ou_workers::ExecutorDeps;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

/// The job (`SECURITY_HUNT_NOTIFICATION_JOB`).
pub const SECURITY_HUNT_NOTIFICATION_JOB: &str = "SecurityHunts:SendNotification";

/// The event people choose how they hear of (`SEND_SECURITY_HUNT_FOUND_NOTIFICATION`).
pub const EVENT_SECURITY_HUNT_FOUND: &str =
    "Send notification when a scheduled hunt that names me or my team finds security events";

/// The email it is sent in.
pub const SECURITY_HUNT_FOUND_TEMPLATE: &str = "SecurityHuntFound.hbs";

/// How many times a queued notification is tried (`attempts: 3`).
const NOTIFICATION_ATTEMPTS: i32 = 3;

/// What `encodeURIComponent` leaves as it is: letters, digits and `-_.!~*'()`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Whom a time is written for: their time zone, and the clock they chose (`SecurityHuntTimeReader`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HuntReader {
    /// Their time zone; UTC when none.
    pub timezone: Option<String>,
    /// Their clock; 12-hour on Automatic.
    pub clock_format: Option<String>,
}

/// A person told what a hunt found (`SecurityHuntRecipient`): no name or address is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HuntRecipient {
    /// Whom to tell.
    pub user_id: Uuid,
    /// How their email writes the window.
    pub reader: HuntReader,
}

/// What every message about a run of a hunt says (`SecurityHuntFoundFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HuntFoundFacts {
    /// The hunt.
    pub hunt_id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub hunt_name: String,
    /// Its search as written.
    pub search_query: String,
    /// How many chip values it keeps beside its search.
    pub filter_count: usize,
    /// The project's name.
    pub project_name: String,
    /// The hunt's page on the events its run counted.
    pub url: String,
    /// How many events the run found.
    pub event_count: u64,
    /// When those events arrived: after the first...
    pub start_time: DateTime<Utc>,
    /// ...up to the second.
    pub end_time: DateTime<Utc>,
}

/// What one notification says, in every form a person may receive it (`SecurityHuntMessage`).
#[derive(Debug, Clone, PartialEq)]
pub struct HuntMessage {
    /// The email's subject.
    pub subject: String,
    /// The email's values.
    pub email_vars: Map<String, Value>,
    /// The text message.
    pub sms: String,
    /// What a call says.
    pub call: String,
    /// The push's title.
    pub push_title: String,
    /// The push's body.
    pub push_body: String,
}

/// "1 security event", "1,234 security events" (`describeSecurityEventCount`).
pub fn describe_security_event_count(count: u64) -> String {
    let digits = count.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let noun = if count == 1 { "event" } else { "events" };
    format!("{grouped} security {noun}")
}

fn filters_text(filter_count: usize) -> String {
    match filter_count {
        0 => String::new(),
        1 => "1 filter".to_string(),
        count => format!("{count} filters"),
    }
}

/// What a hunt searches for, in a message: its search as written, and how many filters it
/// keeps beside it (`describeHuntSearch`).
pub fn describe_hunt_search(search_query: &str, filter_count: usize) -> String {
    let search = ou_model_hooks::js::trim(search_query);
    let filters = filters_text(filter_count);
    match (search.is_empty(), filters.is_empty()) {
        (false, false) => format!("{search} (and {filters})"),
        (false, true) => search.to_string(),
        _ => filters,
    }
}

/// A moment as the person reads it: in their time zone, else UTC, on their clock
/// (`formatHuntTime`).
pub fn format_hunt_time(at: DateTime<Utc>, reader: &HuntReader) -> String {
    let zone = reader
        .timezone
        .as_deref()
        .filter(|zone| !zone.is_empty())
        .unwrap_or("UTC");
    dates_in_timezones(
        at,
        &[zone],
        prefers_twelve_hour(reader.clock_format.as_deref()),
    )
    .into_iter()
    .next()
    .unwrap_or_else(|| at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn encode(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// Where a hunt opens in the Dashboard: its page, and - for a run's window - on exactly the
/// events that run counted (`getHuntLinkInDashboard`): the run's arrivals, which the page reads
/// as a chip, and the times those events can have happened as its time range.
pub fn hunt_link(
    dashboard: &DashboardUrl,
    project_id: Uuid,
    hunt_id: Uuid,
    window: Option<&SecurityHuntRunWindow>,
) -> String {
    let mut url = dashboard.add_route(&format!("/{project_id}/security-events/hunts/{hunt_id}"));
    if let Some(window) = window {
        let shown = run_event_time_range(window);
        let (after, until) = run_arrival(window);
        let params = [
            ("range", "Custom".to_string()),
            ("start", iso(shown.start_time)),
            ("end", iso(shown.end_time)),
            ("arrivedAfter", iso(after)),
            ("arrivedUntil", iso(until)),
        ];
        for (index, (key, value)) in params.iter().enumerate() {
            url.push(if index == 0 { '?' } else { '&' });
            url.push_str(key);
            url.push('=');
            url.push_str(&encode(value));
        }
    }
    url
}

/// What a person is told when a scheduled run of a hunt finds events, in their zone, on their
/// clock (`buildHuntFoundMessage`).
pub fn build_hunt_found_message(facts: &HuntFoundFacts, reader: &HuntReader) -> HuntMessage {
    let found = describe_security_event_count(facts.event_count);
    let from = format_hunt_time(facts.start_time, reader);
    let to = format_hunt_time(facts.end_time, reader);
    let mut vars = Map::new();
    vars.insert("emailTitle".into(), json!(format!("Hunt found {found}")));
    vars.insert(
        "leadSentence".into(),
        json!(format!(
            "The scheduled hunt {} found {found}.",
            facts.hunt_name
        )),
    );
    vars.insert("huntName".into(), json!(facts.hunt_name));
    vars.insert(
        "huntSearch".into(),
        json!(describe_hunt_search(
            &facts.search_query,
            facts.filter_count
        )),
    );
    vars.insert("foundText".into(), json!(found));
    vars.insert("windowText".into(), json!(format!("{from} to {to}")));
    vars.insert("projectName".into(), json!(facts.project_name));
    vars.insert("huntViewLink".into(), json!(facts.url));
    vars.insert(
        "reasonSentence".into(),
        json!("This scheduled hunt tells you, or a team you are on, when it finds security events. Change these emails in User Settings > Notification Settings."),
    );
    HuntMessage {
        subject: format!("Hunt found {found}: {}", facts.hunt_name),
        email_vars: vars,
        sms: build_notification_sms(&format!("Hunt found {found}: {}.", facts.hunt_name)),
        call: format!(
            "This is a message from OneUptime. The scheduled hunt {} found {found}. Open OneUptime to see them. To change these calls go to User Settings in the OneUptime Dashboard. Good bye.",
            facts.hunt_name
        ),
        push_title: format!("Hunt found {found}"),
        push_body: facts.hunt_name.clone(),
    }
}

/// What a hunt's find says in a Slack or Microsoft Teams channel (`buildHuntFoundChannelMarkdown`):
/// the headline, the hunt (to its page on the run's window), its search, and the window, each
/// moment in each reader's own time. The hunt's name and search are the team's own words,
/// escaped where they sit; no event's own words are in it.
pub fn build_hunt_found_channel_markdown(facts: &HuntFoundFacts) -> MarkdownText {
    let found = describe_security_event_count(facts.event_count);
    let search = ou_model_hooks::js::trim(&facts.search_query);
    let filters = filters_text(facts.filter_count);
    let headline = FeedMarkdown::builder()
        .lit("🔎 **Hunt found ")
        .text(&found)
        .lit("**")
        .build();
    let hunt = FeedMarkdown::builder()
        .lit("**[")
        .text(&facts.hunt_name)
        .lit("](")
        .text(&facts.url)
        .lit(")**")
        .build();
    let code = FeedMarkdown::code(search);
    let search_line = match (search.is_empty(), filters.is_empty()) {
        (false, false) => Some(
            FeedMarkdown::builder()
                .lit("Search: ")
                .markdown(&code)
                .lit(" and ")
                .text(&filters)
                .build(),
        ),
        (false, true) => Some(
            FeedMarkdown::builder()
                .lit("Search: ")
                .markdown(&code)
                .build(),
        ),
        (true, false) => Some(
            FeedMarkdown::builder()
                .lit("Search: ")
                .text(&filters)
                .build(),
        ),
        (true, true) => None,
    };
    let start = workspace_message_time::date_and_time(facts.start_time);
    let end = workspace_message_time::date_and_time(facts.end_time);
    let arrived = FeedMarkdown::builder()
        .lit("Events that arrived from ")
        .markdown(&start)
        .lit(" to ")
        .markdown(&end)
        .build();
    let mut lines = vec![headline, hunt];
    lines.extend(search_line);
    lines.push(arrived);
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, "\n\n")
}

/// What a phone shows for the post (`buildHuntFoundChannelText`).
pub fn build_hunt_found_channel_text(facts: &HuntFoundFacts) -> String {
    format!(
        "Hunt found {}: {}",
        describe_security_event_count(facts.event_count),
        facts.hunt_name
    )
}

/// A scheduled run found events: queue the job that tells people (`huntFound`). Never fails (a
/// run's record must not fail because nobody could be told); whether the job was queued.
pub async fn queue_hunt_found(
    pool: &PgPool,
    project_id: Uuid,
    hunt_id: Uuid,
    event_count: u64,
    window: &SecurityHuntRunWindow,
) -> bool {
    let mut job = worker_job(
        SECURITY_HUNT_NOTIFICATION_JOB,
        json!({
            "projectId": project_id.to_string(),
            "securityHuntId": hunt_id.to_string(),
            "eventCount": event_count,
            "startTime": iso(window.start_time),
            "endTime": iso(window.end_time),
        }),
        Duration::ZERO,
        None,
    );
    job.max_attempts = NOTIFICATION_ATTEMPTS;
    enqueue(
        Some(pool),
        &job,
        "SecurityHuntNotifications: could not queue the notification for a hunt:",
    )
    .await
}

/// What a notification's job names (`runJob`): its project, hunt, window and count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HuntFound {
    /// The project.
    pub project_id: Uuid,
    /// The hunt.
    pub hunt_id: Uuid,
    /// How many events its run found.
    pub event_count: u64,
    /// When they arrived.
    pub window: SecurityHuntRunWindow,
}

impl HuntFound {
    /// The job's data read (`runJob`): `None` without its project, hunt, window or a count of
    /// one or more.
    pub fn read(data: &Value) -> Option<Self> {
        let id = |key: &str| {
            data.get(key)
                .and_then(Value::as_str)
                .and_then(|id| Uuid::try_parse(id).ok())
        };
        let date = |key: &str| {
            data.get(key)
                .and_then(Value::as_str)
                .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
                .map(|at| at.with_timezone(&Utc))
        };
        let event_count = data
            .get("eventCount")
            .and_then(Value::as_u64)
            .filter(|count| *count > 0)?;
        Some(Self {
            project_id: id("projectId")?,
            hunt_id: id("securityHuntId")?,
            event_count,
            window: SecurityHuntRunWindow {
                start_time: date("startTime")?,
                end_time: date("endTime")?,
            },
        })
    }
}

/// Tells people what hunts found ([`SecurityHuntNotifications::notify_hunt_found`]).
#[derive(Debug, Clone)]
pub struct SecurityHuntNotifications {
    deps: ExecutorDeps,
    notifications: UserNotificationService,
    dashboard: DashboardUrl,
}

impl SecurityHuntNotifications {
    /// Over `deps`, with the dashboard the server's environment names.
    pub fn new(deps: &ExecutorDeps) -> Self {
        Self {
            deps: deps.clone(),
            notifications: UserNotificationService::from_executor_deps(deps),
            dashboard: DashboardUrl::from_env(&deps.env),
        }
    }

    fn pool(&self) -> &PgPool {
        &self.deps.pool
    }

    /// The job (`runJob`): tells the hunt's people of `data`'s run; who was told. A job without
    /// its project, hunt, window or count is dropped, said in the log.
    pub async fn run_job(&self, data: &Value) -> Result<Vec<HuntRecipient>, String> {
        let data = data.get("data").unwrap_or(data);
        let Some(found) = HuntFound::read(data) else {
            tracing::warn!("SecurityHuntNotifications: a notification job without its project, hunt, window or count was dropped.");
            return Ok(Vec::new());
        };
        self.notify_hunt_found(&found).await
    }

    /// Tells the people a hunt names, and its teams' members, who can read it, that a run found
    /// events, and posts it to the channels of the Security Hunt rules the hunt matches
    /// (`notifyHuntFound`): who was told.
    pub async fn notify_hunt_found(&self, found: &HuntFound) -> Result<Vec<HuntRecipient>, String> {
        let row = sqlx::query(
            r#"SELECT "name", "searchQuery", "filters", "schedule" FROM "SecurityHunt"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(found.hunt_id)
        .bind(found.project_id)
        .fetch_optional(self.pool())
        .await
        .map_err(|error| format!("The hunt could not be read: {error}"))?;
        // Deleted, or taken off its schedule, since it ran: nobody is waiting to hear.
        let Some(row) = row else {
            return Ok(Vec::new());
        };
        let schedule: Option<String> = row.try_get("schedule").ok().flatten();
        if !is_scheduled(schedule.as_deref()) {
            return Ok(Vec::new());
        }
        let name: Option<String> = row.try_get("name").ok().flatten();
        let search_query: Option<String> = row.try_get("searchQuery").ok().flatten();
        let filters: Option<Value> = row.try_get("filters").ok().flatten();

        let people = self.people_of(found).await?;
        let recipients = self.who_can_read(found.project_id, people).await;
        let project_name: Option<String> =
            sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
                .bind(found.project_id)
                .fetch_optional(self.pool())
                .await
                .map_err(|error| format!("The project could not be read: {error}"))?
                .flatten();
        let facts = HuntFoundFacts {
            hunt_id: found.hunt_id,
            project_id: found.project_id,
            hunt_name: name
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Hunt".to_string()),
            search_query: search_query.unwrap_or_default(),
            filter_count: count_filter_values(&read_filters(filters.as_ref())),
            project_name: project_name.unwrap_or_default(),
            url: hunt_link(
                &self.dashboard,
                found.project_id,
                found.hunt_id,
                Some(&found.window),
            ),
            event_count: found.event_count,
            start_time: found.window.start_time,
            end_time: found.window.end_time,
        };
        let notified = if recipients.is_empty() {
            Vec::new()
        } else {
            self.send_to_people(&facts, &recipients).await
        };
        // The channels too, whoever of the people could be told.
        self.post_to_channels(&facts).await;
        Ok(notified)
    }

    /// The people the hunt names, then each member of each team it names who joined, each with
    /// their zone and clock.
    async fn people_of(&self, found: &HuntFound) -> Result<Vec<HuntRecipient>, String> {
        let users = sqlx::query(
            r#"SELECT u."_id" AS "userId", u."timezone", u."clockFormat"
               FROM "SecurityHuntNotifyUser" n
               JOIN "User" u ON u."_id" = n."userId" AND u."deletedAt" IS NULL
               WHERE n."securityHuntId" = $1
               ORDER BY u."_id""#,
        )
        .bind(found.hunt_id)
        .fetch_all(self.pool())
        .await
        .map_err(|error| format!("The people a hunt tells could not be read: {error}"))?;
        let members = sqlx::query(
            r#"SELECT tm."userId", u."timezone", u."clockFormat"
               FROM "SecurityHuntNotifyTeam" n
               JOIN "Team" t ON t."_id" = n."teamId" AND t."deletedAt" IS NULL
               JOIN "TeamMember" tm ON tm."teamId" = n."teamId" AND tm."projectId" = $2
                    AND tm."hasAcceptedInvitation" = TRUE AND tm."deletedAt" IS NULL
               LEFT JOIN "User" u ON u."_id" = tm."userId"
               WHERE n."securityHuntId" = $1
               ORDER BY t."_id", tm."createdAt", tm."_id""#,
        )
        .bind(found.hunt_id)
        .bind(found.project_id)
        .fetch_all(self.pool())
        .await
        .map_err(|error| format!("The teams a hunt tells could not be read: {error}"))?;
        Ok(users
            .iter()
            .chain(members.iter())
            .filter_map(|row| {
                let text = |column: &str| {
                    row.try_get::<Option<String>, _>(column)
                        .ok()
                        .flatten()
                        .filter(|value| !value.is_empty())
                };
                Some(HuntRecipient {
                    user_id: row.try_get::<Option<Uuid>, _>("userId").ok().flatten()?,
                    reader: HuntReader {
                        timezone: text("timezone"),
                        clock_format: text("clockFormat"),
                    },
                })
            })
            .collect())
    }

    /// The people among `people`, each once, who can read the project's hunts and its security
    /// events, by the check their own reads go through (`whoCanRead`).
    async fn who_can_read(
        &self,
        project_id: Uuid,
        people: Vec<HuntRecipient>,
    ) -> Vec<HuntRecipient> {
        let mut readers: Vec<HuntRecipient> = Vec::new();
        let mut seen: Vec<Uuid> = Vec::new();
        for person in people {
            if seen.contains(&person.user_id) {
                continue;
            }
            seen.push(person.user_id);
            if self.can_read_hunts(person.user_id, project_id).await {
                readers.push(person);
            }
        }
        readers
    }

    /// Whether `user_id` is in the project, holding a role that reads its hunts and one that
    /// reads its security events (`canReadHunts`).
    async fn can_read_hunts(&self, user_id: Uuid, project_id: Uuid) -> bool {
        let project = project_id.to_string();
        let props = match props_of_person_in_project(self.pool(), &user_id.to_string(), &project)
            .await
        {
            Ok(props) => props,
            Err(error) => {
                tracing::error!(%user_id, %project_id, error = %error, "SecurityHuntNotifications: could not tell whether a user can read hunts");
                return false;
            }
        };
        let reads_hunts = table("SecurityHunt")
            .is_ok_and(|hunts| holds_any_of(&props, &project, hunts.read_permissions()));
        let reads_events = find_ch_table(SECURITY_EVENT_TABLE)
            .is_some_and(|events| holds_any_of(&props, &project, events.read_permissions()));
        is_project_member(&props, &project) && reads_hunts && reads_events
    }

    /// Each person as they chose to hear; one person's failure is nobody else's
    /// (`sendToPeople`).
    async fn send_to_people(
        &self,
        facts: &HuntFoundFacts,
        recipients: &[HuntRecipient],
    ) -> Vec<HuntRecipient> {
        let mut notified = Vec::new();
        for recipient in recipients {
            let message = build_hunt_found_message(facts, &recipient.reader);
            // A member who joined before this event existed gets it now.
            if let Err(error) =
                ensure_hunt_setting(self.pool(), facts.project_id, recipient.user_id).await
            {
                tracing::error!(user_id = %recipient.user_id, hunt_id = %facts.hunt_id, error = %error, "SecurityHuntNotifications: could not tell a user what a hunt found");
                continue;
            }
            let mut vars = message.email_vars;
            // The push opens the hunt's page (`createSecurityHuntNotification`).
            vars.insert(
                PUSH_DATA_VAR.into(),
                json!({
                    "type": "security-hunt-found",
                    "entityType": "security-hunt",
                    "entityId": facts.hunt_id.to_string(),
                    "projectId": facts.project_id.to_string(),
                    "url": facts.url,
                }),
            );
            vars.insert(
                PUSH_TAG_VAR.into(),
                json!(format!("security-hunt-{}", facts.hunt_id)),
            );
            vars.insert(PUSH_REQUIRE_INTERACTION_VAR.into(), json!(false));
            let request = SendUserNotificationRequest {
                project_id: facts.project_id,
                user_id: recipient.user_id,
                event_type: EVENT_SECURITY_HUNT_FOUND.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: message.subject,
                    is_subject_literal: true,
                    template_type: Some(SECURITY_HUNT_FOUND_TEMPLATE.to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: message.sms,
                call_message: message.call,
                push_title: message.push_title,
                push_body: message.push_body,
                push_url: Some(facts.url.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(facts.project_id),
                    user_id: Some(recipient.user_id),
                    ..NotificationAbout::default()
                },
            };
            match self.notifications.send_user_notification(&request).await {
                Ok(_) => notified.push(recipient.clone()),
                Err(error) => {
                    tracing::error!(user_id = %recipient.user_id, hunt_id = %facts.hunt_id, error = %error, "SecurityHuntNotifications: could not tell a user what a hunt found")
                }
            }
        }
        notified
    }

    /// The find, posted to the channels and chats of the project's Security Hunt rules that
    /// match the hunt as it is now (`postToChannels`). Never fails: the people were told already.
    async fn post_to_channels(&self, facts: &HuntFoundFacts) {
        let mut message = WorkspaceMessage::new(
            WorkspaceRecord::new(
                facts.project_id.to_string(),
                WorkspaceEventType::SecurityHunt,
                facts.hunt_id.to_string(),
            ),
            build_hunt_found_channel_markdown(facts).into_string(),
        );
        message.notification_text = Some(build_hunt_found_channel_text(facts));
        self.deps.workspace_messaging.post_message(&message).await;
    }
}

/// The person's setting for the event, made as Node makes it when they have none: email and
/// push (`addSecurityHuntNotificationSettings`).
async fn ensure_hunt_setting(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId", "eventType",
               "alertByEmail", "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
               "alertByTelegram", "alertByWebhook", "alertBySlack", "alertByMicrosoftTeams",
               "alertByMattermost", "alertByCustomChannel"
           )
           SELECT $1, NOW(), NOW(), 1, $2, $3, $4,
                  TRUE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE
           WHERE NOT EXISTS (
               SELECT 1 FROM "UserNotificationSetting"
               WHERE "projectId" = $2 AND "userId" = $3 AND "eventType" = $4
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(EVENT_SECURITY_HUNT_FOUND)
    .execute(pool)
    .await?;
    Ok(())
}
