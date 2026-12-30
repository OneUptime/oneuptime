//! The owner notifications of what happens to a record - it was created, its state changed, a
//! note was posted on it, incidents or alerts were added to an episode, an announcement was
//! posted on a status page - in Node's words, each with the one feed item that names whom it
//! reached (Node's `<Record>Owners/Send*Notification` jobs, `OwnerNotificationDeliveries` and
//! `OwnerNotificationFeedText`); and what somebody given a role on an incident is told
//! (`IncidentMembers/SendMemberAddedNotification`). What each says is
//! [`super::owner_event_words`]'.
//!
//! Each notification is told as Node's `OwnerNotificationDeliveries` tells it:
//!
//! 1. whom it tells - the record's owners, or the project's when it has none, but for those the
//!    record's on-call page reached already when it was created - is written down first, one
//!    `OwnerNotificationDelivery` row each ([`plan`]);
//! 2. each of them is told once, by email, SMS, call, push and WhatsApp ([`tell`]);
//! 3. once nobody is left to tell, one feed item on the record says so, naming everyone told
//!    and, on a record just created, those its on-call page reached. The monitor, status page
//!    and incident role notifications write none, as Node's did not.
//!
//! A run that stopped part way leaves rows still to tell or a feed item still to write: the
//! next run of the job takes them up ([`resume`]), tells exactly those owners and writes the
//! one feed item. An owner whose every channel failed is told again by a later run, up to
//! five times in all, which Node did not do; the feed item waits until they are told or given
//! up on, so that it names everyone told.
//!
//! A record is marked told once telling its owners failed for nobody, so the next run reads a
//! record whose sends failed again (#14089). An episode's batch of new members is marked told
//! first, as Node did: a batch's notification is its first member and its size, and the next
//! run must not count a member into a second batch.

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::owner_event_words::{
    announcement_recipients, in_batch_order, member_columns, prepare, prepare_announcement,
    prepare_batch, BatchMember, Prepared,
};
use crate::executors::owner_notifications::{
    load_user_locale_prefs, owners_reached_by_on_call_page, resolve_resource_owners,
    start_telling_owner, DeliveryRowParams, Settled, UserLocalePrefs, OWNERS_TOLD_AT_ONCE,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::node_dates::{dates_in_timezones, prefers_twelve_hour};
use crate::notices_on_their_way;
use crate::owner_dispatch::{owner_delivery_left_alone_since, OwnerNotificationKind};
use crate::owner_words::{
    feed_created, feed_members_added, feed_note_posted, feed_notified_line, feed_person_name,
    feed_reached_by_page, feed_state_changed, OwnerPush, RecordNoun,
};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload,
};
use chrono::{DateTime, Utc};
use futures::future::{join_all, ready};
use futures::{stream, StreamExt};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{
    create_feed_item, user_markdown, FeedItem, FeedTable, FEED_NOBODY_NAMED,
};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_runtime::job_failures::one_failed;
use ou_runtime::job_places::WaitsOutside;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How many notifications a stopped run left one run takes up, at most
/// (`OwnerNotificationDeliveries.TAKEN_UP_PER_RUN_AT_MOST`).
const TAKEN_UP_PER_RUN_AT_MOST: i64 = 100;

/// How long telling an owner may take. A mail server that does not answer is asked three times,
/// for a minute each, and whoever still says "Sending" after this was left by a server that
/// stopped.
const TOLD_WITHIN_MINUTES: i64 = 10;

/// `OwnerNotificationFeedEventType.OwnerNotificationSent`.
const OWNER_NOTIFICATION_SENT: &str = "OwnerNotificationSent";

/// The kinds of notification this module tells.
pub(crate) fn tells_kind(kind: OwnerNotificationKind) -> bool {
    use OwnerNotificationKind as K;
    matches!(
        kind,
        K::IncidentCreated
            | K::AlertCreated
            | K::IncidentEpisodeCreated
            | K::AlertEpisodeCreated
            | K::MonitorCreated
            | K::ScheduledMaintenanceCreated
            | K::StatusPageCreated
            | K::IncidentStateChanged
            | K::AlertStateChanged
            | K::IncidentEpisodeStateChanged
            | K::AlertEpisodeStateChanged
            | K::ScheduledMaintenanceStateChanged
            | K::MonitorStatusChanged
            | K::IncidentPublicNotePosted
            | K::IncidentInternalNotePosted
            | K::AlertInternalNotePosted
            | K::IncidentEpisodePublicNotePosted
            | K::IncidentEpisodeInternalNotePosted
            | K::AlertEpisodeInternalNotePosted
            | K::ScheduledMaintenancePublicNotePosted
            | K::ScheduledMaintenanceInternalNotePosted
            | K::IncidentEpisodeIncidentAdded
            | K::AlertEpisodeAlertAdded
            | K::StatusPageAnnouncementCreated
            | K::IncidentMemberAdded
    )
}

/// One owner notification (`OwnerNotificationEvent`): of which kind, about which record, for
/// which event of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Notice {
    /// What it tells of.
    pub kind: OwnerNotificationKind,
    /// The record's project.
    pub project_id: Uuid,
    /// The record the owners are told of.
    pub resource_id: Uuid,
    /// The row whose notification it is: the record, its state change, its note, ...
    pub event_id: Uuid,
    /// A batch's size; 1 for every other notification.
    pub occurrence: i32,
}

impl Notice {
    /// The notification of `event_id` of `resource_id`, told once.
    pub(crate) fn of(
        kind: OwnerNotificationKind,
        project_id: Uuid,
        resource_id: Uuid,
        event_id: Uuid,
    ) -> Self {
        Self {
            kind,
            project_id,
            resource_id,
            event_id,
            occurrence: 1,
        }
    }
}

/// One owner of a notification, as its row says.
#[derive(Debug, Clone)]
struct OwnerRow {
    user_id: Uuid,
    is_project_owner: bool,
    status: String,
    feed_status: Option<String>,
    attempted_at: Option<DateTime<Utc>>,
}

impl OwnerRow {
    fn is(&self, status: &str) -> bool {
        self.status == status
    }

    fn feed_is_pending(&self) -> bool {
        self.feed_status.as_deref() == Some("Pending")
    }

    /// Whether nothing went to them: every method of theirs failed, or none is switched on.
    fn was_sent_nothing(&self) -> bool {
        self.is("Failed") || self.is("Sent") && self.feed_status.as_deref() == Some("NotWritten")
    }

    /// Whether they are still to be told, by a later run or by the one that tells them now.
    fn is_still_told(&self, now: DateTime<Utc>) -> bool {
        let given_up_since = now - chrono::Duration::minutes(TOLD_WITHIN_MINUTES);
        self.is("Pending")
            || self.is("Sending") && self.attempted_at.is_some_and(|at| at > given_up_since)
    }
}

/// The rows of `notice`, in the order they were written.
async fn rows_of(pool: &PgPool, notice: &Notice) -> Result<Vec<OwnerRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "userId", "isProjectOwner", "status", "feedStatus", "attemptedAt"
           FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "projectId" = $4
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(notice.kind.as_str())
    .bind(notice.event_id)
    .bind(notice.occurrence)
    .bind(notice.project_id)
    .fetch_all(pool)
    .await?;
    let mut owners = Vec::with_capacity(rows.len());
    for row in rows {
        owners.push(OwnerRow {
            user_id: row.try_get("userId")?,
            is_project_owner: row
                .try_get::<Option<bool>, _>("isProjectOwner")?
                .unwrap_or(false),
            status: row
                .try_get::<Option<String>, _>("status")?
                .unwrap_or_default(),
            feed_status: row.try_get("feedStatus")?,
            attempted_at: row.try_get("attemptedAt")?,
        });
    }
    Ok(owners)
}

/// Writes down whom `notice` is to tell (`OwnerNotificationDeliveries.plan`): a row each, to be
/// told, in the order given, of those not written down already. A notification that writes a
/// feed item keeps it as still to write on each row.
pub(crate) async fn plan(
    pool: &PgPool,
    notice: &Notice,
    owners: &[Uuid],
    is_project_owners: bool,
    writes_feed_item: bool,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let feed_status = if writes_feed_item {
        "Pending"
    } else {
        "NotWritten"
    };
    let mut seen = HashSet::new();
    let mut order = 0i64;
    for &user_id in owners {
        if !seen.insert(user_id) {
            continue;
        }
        // A microsecond apart, so that their rows keep the order the owners were given.
        let written_at = now + chrono::Duration::microseconds(order);
        order = order.saturating_add(1);
        sqlx::query(
            r#"INSERT INTO "OwnerNotificationDelivery"
               ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence",
                "userId", "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus",
                "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Pending', 0, $9, $10, 'System', $11, $11)
               ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(notice.project_id)
        .bind(notice.kind.as_str())
        .bind(notice.resource_id)
        .bind(notice.event_id)
        .bind(notice.occurrence)
        .bind(user_id)
        .bind(is_project_owners)
        .bind(now)
        .bind(feed_status)
        .bind(written_at)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// What an owner is told: Node's subject, email template and its variables, SMS, call, push
/// and WhatsApp for one notification.
#[derive(Debug, Clone)]
pub(crate) struct Words {
    /// The notification setting it is sent by.
    pub event_type: &'static str,
    /// The email's subject.
    pub subject: String,
    /// The email's template.
    pub template: &'static str,
    /// The email's variables, but for those written for each owner.
    pub vars: Map<String, Value>,
    /// Variables holding a moment, written in each owner's time zones and clock
    /// (`getDateAsFormattedHTMLInMultipleTimezones`).
    pub dates: Vec<(&'static str, DateTime<Utc>)>,
    /// A list variable whose items each hold the moment they were added (`addedAt`).
    pub listed: Option<Listed>,
    /// Whether the owner is told as one of the record's owners (`isOwner`); none: they are
    /// unless the project's owners were told in the record's place.
    pub is_owner: Option<bool>,
    /// The SMS.
    pub sms: String,
    /// What the call says.
    pub call: String,
    /// The push.
    pub push: OwnerPush,
    /// The WhatsApp template.
    pub whatsapp: Option<UserWhatsAppPayload>,
    /// What it is about, for the logs.
    pub about: NotificationAbout,
}

/// An email's list whose items each hold a moment: an episode's new members.
#[derive(Debug, Clone)]
pub(crate) struct Listed {
    /// The variable.
    pub key: &'static str,
    /// Each item, and when it was added.
    pub items: Vec<(Map<String, Value>, DateTime<Utc>)>,
}

/// A moment as Node writes it to `prefs`' reader: in their time zone, or in six when they chose
/// none, on their clock.
pub(crate) fn date_for(at: DateTime<Utc>, prefs: &UserLocalePrefs) -> String {
    let zones: Vec<&str> = prefs.timezone.iter().map(String::as_str).collect();
    dates_in_timezones(
        at,
        &zones,
        prefers_twelve_hour(prefs.clock_format.as_deref()),
    )
    .join("<br/>")
}

impl Words {
    /// The notification `user_id` is sent.
    fn request(
        &self,
        notice: &Notice,
        user_id: Uuid,
        prefs: &UserLocalePrefs,
        is_project_owners: bool,
    ) -> SendUserNotificationRequest {
        let mut vars = self.vars.clone();
        for (key, at) in &self.dates {
            vars.insert((*key).to_string(), Value::String(date_for(*at, prefs)));
        }
        if let Some(listed) = &self.listed {
            let items = listed
                .items
                .iter()
                .map(|(item, added_at)| {
                    let mut item = item.clone();
                    item.insert(
                        "addedAt".to_string(),
                        Value::String(date_for(*added_at, prefs)),
                    );
                    Value::Object(item)
                })
                .collect();
            vars.insert(listed.key.to_string(), Value::Array(items));
        }
        if self.is_owner.unwrap_or(!is_project_owners) {
            vars.insert("isOwner".to_string(), Value::String("true".to_string()));
        }
        self.push.carry_data_in(&mut vars);
        SendUserNotificationRequest {
            project_id: notice.project_id,
            user_id,
            event_type: self.event_type.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: self.subject.clone(),
                is_subject_literal: true,
                template_type: Some(self.template.to_string()),
                vars,
                body: None,
                language: prefs.language.clone(),
            },
            sms_message: self.sms.clone(),
            call_message: self.call.clone(),
            push_title: self.push.title.clone(),
            push_body: self.push.body.clone(),
            push_url: self.push.url.clone(),
            whatsapp: self.whatsapp.clone(),
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(notice.project_id),
                user_id: Some(user_id),
                ..self.about.clone()
            },
        }
    }
}

/// What a notification says to each owner.
#[derive(Debug, Clone)]
pub(crate) enum Says {
    /// The same to every owner.
    Same(Box<Words>),
    /// Each owner of a status page an announcement was posted on, of their page; an owner no
    /// longer among its pages' owners, of its first page; none when it has no page.
    ByOwner {
        /// What each owner is told.
        owners: HashMap<Uuid, Words>,
        /// What anyone else is told.
        otherwise: Option<Box<Words>>,
    },
}

impl Says {
    fn words_for(&self, user_id: Uuid) -> Option<&Words> {
        match self {
            Self::Same(words) => Some(words),
            Self::ByOwner { owners, otherwise } => owners.get(&user_id).or(otherwise.as_deref()),
        }
    }
}

/// What a notification's feed item says (`OwnerNotificationFeedText`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Sentence {
    /// `created`.
    Created(RecordNoun),
    /// `stateChanged`, with the state's name.
    StateChanged(RecordNoun, String),
    /// `notePosted`: whether the note is private.
    NotePosted(RecordNoun, bool),
    /// `membersAdded`: what was added, and how many.
    MembersAdded(&'static str, u64),
}

impl Sentence {
    fn say(&self, is_project_owners: bool) -> String {
        match self {
            Self::Created(noun) => feed_created(*noun, is_project_owners),
            Self::StateChanged(noun, state) => {
                feed_state_changed(*noun, Some(state), is_project_owners)
            }
            Self::NotePosted(noun, is_private) => {
                feed_note_posted(*is_private, Some(*noun), is_project_owners)
            }
            Self::MembersAdded(noun, count) => feed_members_added(noun, *count, is_project_owners),
        }
    }
}

/// How a feed item names an owner told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Naming {
    /// `OwnerNotificationFeedText.personName`: their name, else the part of their address
    /// before the "@".
    Person,
    /// `UserService.getUserMarkdownString`: their name, linked to their page in the project.
    Linked,
    /// `"{personName}, told of {what}"`: what a batch told them of ("2 incidents").
    ToldOf(String),
}

/// A notification's feed item: where it goes, its colour, what it says and how it names whom
/// it reached.
#[derive(Debug, Clone)]
pub(crate) struct FeedOf {
    /// The record's feed.
    pub table: FeedTable,
    /// Its colour.
    pub color: &'static str,
    /// What it says.
    pub sentence: Sentence,
    /// How it names the owners told.
    pub naming: Naming,
}

/// Tells each owner `notice` is still to tell, once: it is handed to all their methods, and the
/// run goes on. Behind it each owner's row is settled and, once nobody is left to tell, the one
/// feed item is written that names everyone told (`notify` of each of Node's jobs). Only the
/// owners a stopped run left alone are told when `resumed`. `left_out`: those the record's
/// on-call page reached, named apart.
pub(crate) async fn tell(
    deps: &ExecutorDeps,
    notice: &Notice,
    prepared: &Prepared,
    left_out: &[Uuid],
    resumed: bool,
    now: DateTime<Utc>,
) -> Result<(), HandlerError> {
    let pool = &deps.pool;
    let rows = rows_of(pool, notice).await.map_err(failed)?;
    if rows.is_empty() {
        return Ok(());
    }
    let is_project_owners = rows.iter().all(|row| row.is_project_owner);
    let left_alone_since = owner_delivery_left_alone_since(now);
    let to_tell: Vec<Uuid> = rows
        .iter()
        .filter(|row| {
            row.is("Pending")
                && (!resumed || row.attempted_at.is_none_or(|at| at <= left_alone_since))
        })
        .map(|row| row.user_id)
        .collect();
    let notifications = &UserNotificationService::from_executor_deps(deps);
    let settled: Vec<Settled> = stream::iter(to_tell)
        .map(|user_id| async move {
            let Some(words) = prepared.says.words_for(user_id) else {
                give_up_owner(pool, notice, user_id, now).await;
                return None;
            };
            let prefs = load_user_locale_prefs(pool, user_id).await;
            let request = words.request(notice, user_id, &prefs, is_project_owners);
            let params = DeliveryRowParams {
                project_id: notice.project_id,
                kind: notice.kind.as_str(),
                resource_id: notice.resource_id,
                event_id: notice.event_id,
                occurrence: notice.occurrence,
                user_id,
                is_project_owner: is_project_owners,
                writes_feed: prepared.feed.is_some(),
                now,
            };
            let being_told = start_telling_owner(pool, notifications, &params, &request);
            being_told.await.ok()
        })
        .buffer_unordered(OWNERS_TOLD_AT_ONCE)
        .filter_map(ready)
        .collect()
        .await;
    let (deps, notice) = (deps.clone(), *notice);
    let (feed, left_out) = (prepared.feed.clone(), left_out.to_vec());
    notices_on_their_way::start(async move {
        join_all(settled).outside().await;
        settle_feed(&deps, &notice, feed.as_ref(), &left_out, now).await;
    });
    Ok(())
}

/// Writes `notice`'s feed item once nobody is left to tell (`isFeedItemToWrite`), naming
/// everyone a message went to whose feed item is still to write, and says so on its rows
/// (`feedItemWritten`). A notification that told nobody, or writes no feed item, has its rows
/// say none is written. Never fails: what goes wrong is logged.
async fn settle_feed(
    deps: &ExecutorDeps,
    notice: &Notice,
    feed: Option<&FeedOf>,
    left_out: &[Uuid],
    now: DateTime<Utc>,
) {
    let pool = &deps.pool;
    let rows = match rows_of(pool, notice).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                kind = notice.kind.as_str(),
                event_id = %notice.event_id,
                error = %error,
                "whom an owner notification told could not be read; its feed item is written by a later run"
            );
            return;
        }
    };
    // Whoever tells the last of them writes the feed item.
    if rows.iter().any(|row| row.is_still_told(now)) || !rows.iter().any(OwnerRow::feed_is_pending)
    {
        return;
    }
    let told: Vec<Uuid> = rows
        .iter()
        .filter(|row| row.is("Sent") && row.feed_is_pending())
        .map(|row| row.user_id)
        .collect();
    let Some(feed) = feed.filter(|_| !told.is_empty()) else {
        settle_feed_status(pool, notice, false, now).await;
        return;
    };
    let is_project_owners = rows.iter().all(|row| row.is_project_owner);
    // Of those left out, none a run wrote down to be told: they are told as planned.
    let planned: HashSet<Uuid> = rows
        .iter()
        .filter(|row| !row.was_sent_nothing())
        .map(|row| row.user_id)
        .collect();
    let left_out: Vec<Uuid> = left_out
        .iter()
        .copied()
        .filter(|user_id| !planned.contains(user_id))
        .collect();
    let mut more = String::new();
    for line in named(deps, notice, &feed.naming, &told).await {
        more.push_str(&feed_notified_line(&line));
    }
    if !left_out.is_empty() {
        let names = people(pool, &left_out).await;
        let people: Vec<MarkdownText> = left_out
            .iter()
            .map(|user_id| person_name(&names, *user_id))
            .collect();
        more.push_str(&feed_reached_by_page(&people));
    }
    let item = FeedItem {
        record_id: notice.resource_id.to_string(),
        project_id: notice.project_id.to_string(),
        event_type: OWNER_NOTIFICATION_SENT.to_string(),
        feed_info_in_markdown: feed.sentence.say(is_project_owners),
        more_information_in_markdown: Some(more).filter(|more| !more.is_empty()),
        display_color: Some(feed.color.to_string()),
        ..FeedItem::default()
    };
    let written = create_feed_item(&deps.service, feed.table, item)
        .await
        .is_some();
    settle_feed_status(pool, notice, written, now).await;
}

/// The owners told, each as the feed item names them, in order.
async fn named(
    deps: &ExecutorDeps,
    notice: &Notice,
    naming: &Naming,
    told: &[Uuid],
) -> Vec<MarkdownText> {
    match naming {
        Naming::Person | Naming::ToldOf(_) => {
            let names = people(&deps.pool, told).await;
            told.iter()
                .map(|user_id| {
                    let person = person_name(&names, *user_id);
                    match naming {
                        Naming::ToldOf(what) => FeedMarkdown::template(
                            &["", ", told of ", ""],
                            &[MarkdownArg::Markdown(&person), MarkdownArg::Text(what)],
                        ),
                        _ => person,
                    }
                })
                .collect()
        }
        Naming::Linked => {
            let dashboard = DashboardUrl::from_env(&deps.env);
            let project = notice.project_id.to_string();
            let mut lines = Vec::with_capacity(told.len());
            for user_id in told {
                lines.push(
                    user_markdown(
                        &deps.service,
                        &dashboard,
                        &user_id.to_string(),
                        Some(&project),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(FEED_NOBODY_NAMED)])
                    }),
                );
            }
            lines
        }
    }
}

/// The names and addresses of `users`.
async fn people(pool: &PgPool, users: &[Uuid]) -> HashMap<Uuid, (Option<String>, Option<String>)> {
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name"::text, "email"::text FROM "User" WHERE "_id" = ANY($1)"#,
    )
    .bind(users)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .map(|(id, name, email)| (id, (name, email)))
        .collect()
}

fn person_name(
    names: &HashMap<Uuid, (Option<String>, Option<String>)>,
    user_id: Uuid,
) -> MarkdownText {
    let (name, email) = names.get(&user_id).cloned().unwrap_or_default();
    feed_person_name(name.as_deref(), email.as_deref())
}

/// Says on `notice`'s rows whether its feed item was written (`settleFeedItem`).
async fn settle_feed_status(pool: &PgPool, notice: &Notice, written: bool, now: DateTime<Utc>) {
    if let Err(error) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "feedStatus" = $5, "updatedAt" = $6, "version" = "version" + 1
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "projectId" = $4
             AND "feedStatus" = 'Pending' AND "deletedAt" IS NULL"#,
    )
    .bind(notice.kind.as_str())
    .bind(notice.event_id)
    .bind(notice.occurrence)
    .bind(notice.project_id)
    .bind(if written { "Written" } else { "NotWritten" })
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            kind = notice.kind.as_str(),
            event_id = %notice.event_id,
            error = %error,
            "whether an owner notification's feed item was written could not be recorded"
        );
    }
}

/// `user_id` is not told of `notice`: the notification can no longer reach them.
async fn give_up_owner(pool: &PgPool, notice: &Notice, user_id: Uuid, now: DateTime<Utc>) {
    if let Err(error) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = 'Failed', "attemptedAt" = $6, "updatedAt" = $6, "version" = "version" + 1
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "projectId" = $4
             AND "userId" = $5 AND "status" = 'Pending' AND "deletedAt" IS NULL"#,
    )
    .bind(notice.kind.as_str())
    .bind(notice.event_id)
    .bind(notice.occurrence)
    .bind(notice.project_id)
    .bind(user_id)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            kind = notice.kind.as_str(),
            user_id = %user_id,
            error = %error,
            "that an owner is not told could not be recorded"
        );
    }
}

/// The owners `notice` has not told yet are not told, and its feed item is not written: the
/// record it is about is gone (`OwnerNotificationDelivery.giveUp`).
async fn give_up(pool: &PgPool, notice: &Notice, now: DateTime<Utc>) {
    tracing::warn!(
        kind = notice.kind.as_str(),
        event_id = %notice.event_id,
        "not telling the owners of a notification whose record is gone"
    );
    if let Err(error) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = CASE WHEN "status" = 'Pending' THEN 'Failed' ELSE "status" END,
               "feedStatus" = CASE WHEN "feedStatus" = 'Pending' THEN 'NotWritten' ELSE "feedStatus" END,
               "updatedAt" = $5, "version" = "version" + 1
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "projectId" = $4
             AND ("status" = 'Pending' OR "feedStatus" = 'Pending') AND "deletedAt" IS NULL"#,
    )
    .bind(notice.kind.as_str())
    .bind(notice.event_id)
    .bind(notice.occurrence)
    .bind(notice.project_id)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            kind = notice.kind.as_str(),
            event_id = %notice.event_id,
            error = %error,
            "that a notification's owners are not told could not be recorded"
        );
    }
}

/// Takes up the notifications of `kinds` a stopped run left part way - owners still to tell,
/// or the feed item still to write, left alone for a while - and tells each again as its job
/// does, its record read again (`OwnerNotificationDeliveries.resume`): how many it took up.
pub(crate) async fn resume(
    deps: &ExecutorDeps,
    kinds: &[OwnerNotificationKind],
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let kinds: Vec<OwnerNotificationKind> = kinds
        .iter()
        .copied()
        .filter(|kind| tells_kind(*kind))
        .collect();
    if kinds.is_empty() {
        return Ok(0);
    }
    let names: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
    let left = sqlx::query(
        r#"SELECT "kind", "projectId", "resourceId", "eventId", "occurrence"
           FROM "OwnerNotificationDelivery"
           WHERE "deletedAt" IS NULL AND "kind" = ANY($1)
             AND ("status" = 'Pending' OR "feedStatus" = 'Pending')
             AND "attemptedAt" <= $2
           GROUP BY "kind", "projectId", "resourceId", "eventId", "occurrence"
           ORDER BY MIN("attemptedAt") ASC
           LIMIT $3"#,
    )
    .bind(&names)
    .bind(owner_delivery_left_alone_since(now))
    .bind(TAKEN_UP_PER_RUN_AT_MOST)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let mut taken_up = 0u64;
    for row in left {
        if deadline.has_passed() {
            break;
        }
        let name: String = row.try_get("kind").map_err(failed)?;
        let Some(kind) = kinds.iter().copied().find(|kind| kind.as_str() == name) else {
            continue;
        };
        let notice = Notice {
            kind,
            project_id: row.try_get("projectId").map_err(failed)?,
            resource_id: row.try_get("resourceId").map_err(failed)?,
            event_id: row.try_get("eventId").map_err(failed)?,
            occurrence: row.try_get("occurrence").map_err(failed)?,
        };
        match prepare(deps, &notice).await {
            Ok(Some(prepared)) => {
                tell(deps, &notice, &prepared, &[], true, now).await?;
                taken_up = taken_up.saturating_add(1);
            }
            Ok(None) => give_up(&deps.pool, &notice, now).await,
            Err(error) => {
                tracing::error!(
                    kind = notice.kind.as_str(),
                    event_id = %notice.event_id,
                    error = %error,
                    "a notification a stopped run left could not be read again; a later run tries again"
                );
                one_failed("notifications", &error);
            }
        }
    }
    Ok(taken_up)
}

// ============================================================================
// The jobs: the records due, whom each tells, and the take
// ============================================================================

/// A table whose rows a job tells the owners of: the record itself, a state change or a note.
#[derive(Debug, Clone, Copy)]
struct Source {
    kind: OwnerNotificationKind,
    table: &'static str,
    /// The column naming the record the row is of; none when the row is the record.
    record_column: Option<&'static str>,
    /// The column saying the row's owners were told.
    told_column: &'static str,
    /// Only a published note is told of.
    only_published: bool,
    /// A created incident or alert, held until its owners are in (`CreatedNotificationHold`).
    held: bool,
}

const fn source(
    kind: OwnerNotificationKind,
    table: &'static str,
    record_column: Option<&'static str>,
    told_column: &'static str,
) -> Source {
    Source {
        kind,
        table,
        record_column,
        told_column,
        only_published: false,
        held: false,
    }
}

/// Where a record's owners are named: by person, by team, and the column naming the record.
#[derive(Debug, Clone, Copy)]
struct OwnersOf {
    users: &'static str,
    teams: &'static str,
    column: &'static str,
}

/// Whom a job tells.
#[derive(Debug, Clone, Copy)]
enum Tells {
    /// The record's owners, or the project's when it has none.
    OwnersOf(OwnersOf),
    /// The person the row names: somebody given a role on an incident.
    PersonNamed,
}

/// One job of this module's but the batches and the announcements.
#[derive(Debug, Clone, Copy)]
struct EventJob {
    name: &'static str,
    sources: &'static [Source],
    tells: Tells,
    /// The column of the on-call page's timeline naming the record, when the record's creation
    /// leaves out the owners its page reached (`OwnersReachedByAPage`).
    paged_by: Option<&'static str>,
}

use OwnerNotificationKind as K;

const INCIDENT_OWNERS: OwnersOf = OwnersOf {
    users: "IncidentOwnerUser",
    teams: "IncidentOwnerTeam",
    column: "incidentId",
};
const ALERT_OWNERS: OwnersOf = OwnersOf {
    users: "AlertOwnerUser",
    teams: "AlertOwnerTeam",
    column: "alertId",
};
const INCIDENT_EPISODE_OWNERS: OwnersOf = OwnersOf {
    users: "IncidentEpisodeOwnerUser",
    teams: "IncidentEpisodeOwnerTeam",
    column: "incidentEpisodeId",
};
const ALERT_EPISODE_OWNERS: OwnersOf = OwnersOf {
    users: "AlertEpisodeOwnerUser",
    teams: "AlertEpisodeOwnerTeam",
    column: "alertEpisodeId",
};
const MAINTENANCE_OWNERS: OwnersOf = OwnersOf {
    users: "ScheduledMaintenanceOwnerUser",
    teams: "ScheduledMaintenanceOwnerTeam",
    column: "scheduledMaintenanceId",
};
const MONITOR_OWNERS: OwnersOf = OwnersOf {
    users: "MonitorOwnerUser",
    teams: "MonitorOwnerTeam",
    column: "monitorId",
};
const STATUS_PAGE_OWNERS: OwnersOf = OwnersOf {
    users: "StatusPageOwnerUser",
    teams: "StatusPageOwnerTeam",
    column: "statusPageId",
};

const CREATED_RECORD: &str = "isOwnerNotifiedOfResourceCreation";
const CREATED_EPISODE: &str = "isOwnerNotifiedOfEpisodeCreation";
const TOLD: &str = "isOwnerNotified";

const fn published(source: Source) -> Source {
    Source {
        only_published: true,
        ..source
    }
}

const fn held(source: Source) -> Source {
    Source {
        held: true,
        ..source
    }
}

const EVENT_JOBS: &[EventJob] = &[
    EventJob {
        name: "IncidentOwner:SendCreatedResourceEmail",
        sources: &[held(source(
            K::IncidentCreated,
            "Incident",
            None,
            CREATED_RECORD,
        ))],
        tells: Tells::OwnersOf(INCIDENT_OWNERS),
        paged_by: Some("triggeredByIncidentId"),
    },
    EventJob {
        name: "AlertOwner:SendCreatedResourceEmail",
        sources: &[held(source(
            K::AlertCreated,
            "Alert",
            None,
            "isOwnerNotifiedOfAlertCreation",
        ))],
        tells: Tells::OwnersOf(ALERT_OWNERS),
        paged_by: Some("triggeredByAlertId"),
    },
    EventJob {
        name: "IncidentEpisodeOwner:SendCreatedResourceEmail",
        sources: &[source(
            K::IncidentEpisodeCreated,
            "IncidentEpisode",
            None,
            CREATED_EPISODE,
        )],
        tells: Tells::OwnersOf(INCIDENT_EPISODE_OWNERS),
        paged_by: Some("triggeredByIncidentEpisodeId"),
    },
    EventJob {
        name: "AlertEpisodeOwner:SendCreatedResourceEmail",
        sources: &[source(
            K::AlertEpisodeCreated,
            "AlertEpisode",
            None,
            CREATED_EPISODE,
        )],
        tells: Tells::OwnersOf(ALERT_EPISODE_OWNERS),
        paged_by: Some("triggeredByAlertEpisodeId"),
    },
    EventJob {
        name: "MonitorOwner:SendCreatedResourceEmail",
        sources: &[source(K::MonitorCreated, "Monitor", None, CREATED_RECORD)],
        tells: Tells::OwnersOf(MONITOR_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "ScheduledMaintenanceOwner:SendCreatedResourceEmail",
        sources: &[source(
            K::ScheduledMaintenanceCreated,
            "ScheduledMaintenance",
            None,
            CREATED_RECORD,
        )],
        tells: Tells::OwnersOf(MAINTENANCE_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "StatusPageOwner:SendCreatedResourceEmail",
        sources: &[source(
            K::StatusPageCreated,
            "StatusPage",
            None,
            CREATED_RECORD,
        )],
        tells: Tells::OwnersOf(STATUS_PAGE_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "IncidentOwner:SendStateChangeEmail",
        sources: &[source(
            K::IncidentStateChanged,
            "IncidentStateTimeline",
            Some("incidentId"),
            TOLD,
        )],
        tells: Tells::OwnersOf(INCIDENT_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "AlertOwner:SendStateChangeEmail",
        sources: &[source(
            K::AlertStateChanged,
            "AlertStateTimeline",
            Some("alertId"),
            TOLD,
        )],
        tells: Tells::OwnersOf(ALERT_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "IncidentEpisodeOwner:SendStateChangeEmail",
        sources: &[source(
            K::IncidentEpisodeStateChanged,
            "IncidentEpisodeStateTimeline",
            Some("incidentEpisodeId"),
            TOLD,
        )],
        tells: Tells::OwnersOf(INCIDENT_EPISODE_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "AlertEpisodeOwner:SendStateChangeEmail",
        sources: &[source(
            K::AlertEpisodeStateChanged,
            "AlertEpisodeStateTimeline",
            Some("alertEpisodeId"),
            TOLD,
        )],
        tells: Tells::OwnersOf(ALERT_EPISODE_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "ScheduledMaintenanceOwner:SendStateChangeEmail",
        sources: &[source(
            K::ScheduledMaintenanceStateChanged,
            "ScheduledMaintenanceStateTimeline",
            Some("scheduledMaintenanceId"),
            TOLD,
        )],
        tells: Tells::OwnersOf(MAINTENANCE_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "MonitorOwner:SendStatusChangeEmail",
        sources: &[source(
            K::MonitorStatusChanged,
            "MonitorStatusTimeline",
            Some("monitorId"),
            TOLD,
        )],
        tells: Tells::OwnersOf(MONITOR_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "IncidentOwner:SendsNotePostedEmail",
        sources: &[
            published(source(
                K::IncidentPublicNotePosted,
                "IncidentPublicNote",
                Some("incidentId"),
                TOLD,
            )),
            source(
                K::IncidentInternalNotePosted,
                "IncidentInternalNote",
                Some("incidentId"),
                TOLD,
            ),
        ],
        tells: Tells::OwnersOf(INCIDENT_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "AlertOwner:SendsNotePostedEmail",
        sources: &[source(
            K::AlertInternalNotePosted,
            "AlertInternalNote",
            Some("alertId"),
            TOLD,
        )],
        tells: Tells::OwnersOf(ALERT_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "IncidentEpisodeOwner:SendsNotePostedEmail",
        sources: &[
            published(source(
                K::IncidentEpisodePublicNotePosted,
                "IncidentEpisodePublicNote",
                Some("incidentEpisodeId"),
                TOLD,
            )),
            source(
                K::IncidentEpisodeInternalNotePosted,
                "IncidentEpisodeInternalNote",
                Some("incidentEpisodeId"),
                TOLD,
            ),
        ],
        tells: Tells::OwnersOf(INCIDENT_EPISODE_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "AlertEpisodeOwner:SendsNotePostedEmail",
        sources: &[source(
            K::AlertEpisodeInternalNotePosted,
            "AlertEpisodeInternalNote",
            Some("alertEpisodeId"),
            TOLD,
        )],
        tells: Tells::OwnersOf(ALERT_EPISODE_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "ScheduledMaintenanceOwner:SendsNotePostedEmail",
        sources: &[
            published(source(
                K::ScheduledMaintenancePublicNotePosted,
                "ScheduledMaintenancePublicNote",
                Some("scheduledMaintenanceId"),
                TOLD,
            )),
            source(
                K::ScheduledMaintenanceInternalNotePosted,
                "ScheduledMaintenanceInternalNote",
                Some("scheduledMaintenanceId"),
                TOLD,
            ),
        ],
        tells: Tells::OwnersOf(MAINTENANCE_OWNERS),
        paged_by: None,
    },
    EventJob {
        name: "IncidentMember:SendMemberAddedEmail",
        sources: &[source(
            K::IncidentMemberAdded,
            "IncidentMember",
            Some("incidentId"),
            "isMemberNotified",
        )],
        tells: Tells::PersonNamed,
        paged_by: None,
    },
];

/// The names of the jobs this module runs.
pub(crate) fn runs_job(job_name: &str) -> bool {
    EVENT_JOBS.iter().any(|job| job.name == job_name)
        || matches!(
            job_name,
            "IncidentEpisodeOwner:SendIncidentAddedEmail"
                | "AlertEpisodeOwner:SendAlertAddedEmail"
                | "StatusPageOwner:SendAnnouncementCreatedEmail"
        )
}

/// Runs the job named `job_name`, one of this module's ([`runs_job`]): how many records it read.
pub(crate) async fn run(
    deps: &ExecutorDeps,
    job_name: &str,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    if let Some(job) = EVENT_JOBS.iter().find(|job| job.name == job_name) {
        return run_event_job(deps, job, deadline, now).await;
    }
    match job_name {
        "IncidentEpisodeOwner:SendIncidentAddedEmail" => {
            run_batches(deps, K::IncidentEpisodeIncidentAdded, deadline, now).await
        }
        "AlertEpisodeOwner:SendAlertAddedEmail" => {
            run_batches(deps, K::AlertEpisodeAlertAdded, deadline, now).await
        }
        "StatusPageOwner:SendAnnouncementCreatedEmail" => {
            run_announcements(deps, deadline, now).await
        }
        _ => Err(HandlerError::Failed(format!(
            "{job_name} tells nobody of a record's events"
        ))),
    }
}

/// A row due: its id, its project and the record it is of.
struct DueRow {
    id: Uuid,
    project_id: Uuid,
    record_id: Uuid,
    /// What said that it is due.
    is_told: bool,
    held_since: Option<DateTime<Utc>>,
}

async fn due_rows(
    pool: &PgPool,
    source: &Source,
    now: DateTime<Utc>,
) -> Result<Vec<DueRow>, HandlerError> {
    let record = source.record_column.unwrap_or("_id");
    let published = if source.only_published {
        r#" AND "isPublished" = TRUE"#
    } else {
        ""
    };
    let due = if source.held {
        format!(
            r#"(("{told}" = FALSE AND "createdAt" <= $2)
                OR ("createdNotificationHeldAt" IS NOT NULL AND "createdNotificationHeldAt" <= $3))"#,
            told = source.told_column
        )
    } else {
        format!(r#""{told}" = FALSE"#, told = source.told_column)
    };
    let held_since = if source.held {
        r#""createdNotificationHeldAt""#
    } else {
        "NULL::timestamptz"
    };
    let sql = format!(
        r#"SELECT "_id", "projectId", "{record}" AS "recordId", "{told}" AS "isTold",
                  {held_since} AS "heldSince"
           FROM "{table}"
           WHERE "deletedAt" IS NULL AND {due}{published}
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
        table = source.table,
        told = source.told_column,
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(crate::executors::owner_notifications::BATCH_LIMIT);
    if source.held {
        query = query
            .bind(
                now - chrono::Duration::minutes(
                    crate::owner_dispatch::CREATED_NOTIFICATION_SENT_AFTER_MINUTES,
                ),
            )
            .bind(
                now - chrono::Duration::minutes(
                    crate::owner_dispatch::CREATED_NOTIFICATION_HELD_MAX_MINUTES,
                ),
            );
    }
    let rows = query.fetch_all(pool).await.map_err(failed)?;
    let mut due_rows = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(record_id) = row.try_get::<Option<Uuid>, _>("recordId").map_err(failed)? else {
            continue;
        };
        due_rows.push(DueRow {
            id: row.try_get("_id").map_err(failed)?,
            project_id: row.try_get("projectId").map_err(failed)?,
            record_id,
            is_told: row.try_get("isTold").map_err(failed)?,
            held_since: row.try_get("heldSince").map_err(failed)?,
        });
    }
    Ok(due_rows)
}

/// Marks `row` told, so that no run reads it again, while it still is as it was read
/// (`takeCreatedNotification`): whether this run may tell its owners. One whose hold ended
/// meanwhile is read again by the next run.
async fn take(
    pool: &PgPool,
    source: &Source,
    row: &DueRow,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let (ends_hold, as_read) = if source.held {
        (
            r#""createdNotificationHeldAt" = NULL,"#,
            r#" AND "createdNotificationHeldAt" IS NOT DISTINCT FROM $4"#,
        )
    } else {
        ("", "")
    };
    // A public note no longer published is not taken: its owners hear of it once it is.
    let published = if source.only_published {
        r#" AND "isPublished" = TRUE"#
    } else {
        ""
    };
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{told}" = TRUE, {ends_hold} "updatedAt" = $2, "version" = "version" + 1
           WHERE "_id" = $1 AND "{told}" = $3 AND "deletedAt" IS NULL{as_read}{published}"#,
        table = source.table,
        told = source.told_column,
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(row.id)
        .bind(now)
        .bind(row.is_told);
    if source.held {
        query = query.bind(row.held_since);
    }
    let taken = query.execute(pool).await.map_err(failed)?;
    Ok(taken.rows_affected() > 0)
}

/// The record's owners in the order Node read them (`findOwners`): those named first, in the
/// order they were made owners, then the members of its teams; the project's owners, told in
/// its place, by id.
async fn owners_in_order(
    pool: &PgPool,
    owners_of: OwnersOf,
    record_id: Uuid,
    owners: Vec<Uuid>,
) -> Vec<Uuid> {
    let named: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "userId" FROM "{users}"
           WHERE "{column}" = $1 AND "userId" IS NOT NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
        users = owners_of.users,
        column = owners_of.column,
    )))
    .bind(record_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let mut owners = owners;
    owners.sort_by_key(|user| {
        (
            named
                .iter()
                .position(|named| named == user)
                .unwrap_or(usize::MAX),
            user.to_string(),
        )
    });
    owners
}

/// The person `row_id` of `source` names; none when the row is gone.
async fn person_named(
    pool: &PgPool,
    source: &Source,
    row_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    let person: Option<Option<Uuid>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "userId" FROM "{table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        table = source.table,
    )))
    .bind(row_id)
    .fetch_optional(pool)
    .await?;
    Ok(person.flatten())
}

/// Runs `job`: each row due, those it tells planned, the row taken, then they are told, as Node
/// did. Whoever cannot be told now is told by a later run ([`resume`]).
async fn run_event_job(
    deps: &ExecutorDeps,
    job: &EventJob,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let pool = &deps.pool;
    let mut processed = 0u64;
    for source in job.sources {
        for row in due_rows(pool, source, now).await? {
            if deadline.has_passed() {
                return Ok(processed);
            }
            processed = processed.saturating_add(1);
            let notice = Notice::of(source.kind, row.project_id, row.record_id, row.id);
            let prepared = match prepare(deps, &notice).await {
                Ok(Some(prepared)) => prepared,
                // The record or its event is gone: nobody can be told of it.
                Ok(None) => {
                    take(pool, source, &row, now).await?;
                    continue;
                }
                Err(error) => {
                    tracing::error!(
                        job = job.name,
                        row_id = %row.id,
                        error = %error,
                        "a record to tell the owners of could not be read; the next run tries again"
                    );
                    one_failed("records", &error);
                    continue;
                }
            };
            let (owners, is_project_owners) = match job.tells {
                Tells::OwnersOf(owners_of) => {
                    let (owners, is_project_owners) = resolve_resource_owners(
                        pool,
                        row.project_id,
                        owners_of.users,
                        owners_of.teams,
                        owners_of.column,
                        row.record_id,
                        true,
                    )
                    .await
                    .map_err(failed)?;
                    let owners = owners_in_order(pool, owners_of, row.record_id, owners).await;
                    (owners, is_project_owners)
                }
                Tells::PersonNamed => {
                    let person = person_named(pool, source, row.id).await.map_err(failed)?;
                    (person.into_iter().collect(), false)
                }
            };
            let left_out: Vec<Uuid> = match job.paged_by {
                Some(column) => {
                    let paged =
                        owners_reached_by_on_call_page(pool, row.project_id, column, row.record_id)
                            .await;
                    owners
                        .iter()
                        .copied()
                        .filter(|user| paged.contains(user))
                        .collect()
                }
                None => Vec::new(),
            };
            let to_tell: Vec<Uuid> = owners
                .iter()
                .copied()
                .filter(|user| !left_out.contains(user))
                .collect();
            plan(
                pool,
                &notice,
                &to_tell,
                is_project_owners,
                prepared.feed.is_some(),
                now,
            )
            .await
            .map_err(failed)?;
            if take(pool, source, &row, now).await? {
                tell(deps, &notice, &prepared, &left_out, false, now).await?;
            }
        }
    }
    Ok(processed)
}

/// Runs a batch job (`IncidentEpisodeOwner:SendIncidentAddedEmail`,
/// `AlertEpisodeOwner:SendAlertAddedEmail`): each episode's members not yet told of are one
/// batch, told of in one notification; the batch is planned, taken, then told, as Node did.
async fn run_batches(
    deps: &ExecutorDeps,
    kind: OwnerNotificationKind,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let pool = &deps.pool;
    let (table, episode_column, record_column, told_column) = member_columns(kind);
    let owners = if kind == K::AlertEpisodeAlertAdded {
        ALERT_EPISODE_OWNERS
    } else {
        INCIDENT_EPISODE_OWNERS
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "projectId", "{episode_column}" AS "episodeId",
                  "{record_column}" AS "recordId",
                  COALESCE("addedAt", "createdAt") AS "addedAt", "createdAt"
           FROM "{table}"
           WHERE "deletedAt" IS NULL AND "{told_column}" = FALSE
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $1"#
    )))
    .bind(crate::executors::owner_notifications::BATCH_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    // Each episode's members, in the order its first was read.
    let mut batches: Vec<(Uuid, Uuid, Vec<BatchMember>)> = Vec::new();
    for row in rows {
        let (Some(id), Some(project_id), Some(episode_id), Some(record_id)) = (
            row.try_get::<Option<Uuid>, _>("_id").map_err(failed)?,
            row.try_get::<Option<Uuid>, _>("projectId")
                .map_err(failed)?,
            row.try_get::<Option<Uuid>, _>("episodeId")
                .map_err(failed)?,
            row.try_get::<Option<Uuid>, _>("recordId").map_err(failed)?,
        ) else {
            continue;
        };
        let member = BatchMember {
            id,
            record_id,
            added_at: row.try_get("addedAt").map_err(failed)?,
            created_at: row.try_get("createdAt").map_err(failed)?,
        };
        match batches
            .iter_mut()
            .find(|(episode, _, _)| *episode == episode_id)
        {
            Some((_, _, members)) => members.push(member),
            None => batches.push((episode_id, project_id, vec![member])),
        }
    }
    let mut processed = 0u64;
    for (episode_id, project_id, mut members) in batches {
        if deadline.has_passed() {
            break;
        }
        in_batch_order(&mut members);
        let Some(first) = members.first().map(|member| member.id) else {
            continue;
        };
        processed = processed.saturating_add(u64::try_from(members.len()).unwrap_or(0));
        let notice = Notice {
            kind,
            project_id,
            resource_id: episode_id,
            event_id: first,
            occurrence: i32::try_from(members.len()).unwrap_or(i32::MAX),
        };
        let prepared = match prepare_batch(deps, &notice, &members).await {
            Ok(prepared) => prepared,
            Err(error) => {
                tracing::error!(
                    episode_id = %episode_id,
                    error = %error,
                    "an episode's new members could not be read; the next run tries again"
                );
                one_failed("episodes", &error);
                continue;
            }
        };
        if let Some(prepared) = &prepared {
            let (episode_owners, is_project_owners) = resolve_resource_owners(
                pool,
                project_id,
                owners.users,
                owners.teams,
                owners.column,
                episode_id,
                true,
            )
            .await
            .map_err(failed)?;
            let episode_owners = owners_in_order(pool, owners, episode_id, episode_owners).await;
            plan(
                pool,
                &notice,
                &episode_owners,
                is_project_owners,
                prepared.feed.is_some(),
                now,
            )
            .await
            .map_err(failed)?;
        }
        // Taken before its owners are told, so that a later run neither tells of it again nor
        // counts its members into another batch.
        let ids: Vec<Uuid> = members.iter().map(|member| member.id).collect();
        let taken: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}"
               SET "{told_column}" = TRUE, "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = ANY($1) AND "{told_column}" = FALSE AND "deletedAt" IS NULL
               RETURNING "_id""#
        )))
        .bind(&ids)
        .bind(now)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let Some(prepared) = prepared.filter(|_| !taken.is_empty()) else {
            continue;
        };
        tell(deps, &notice, &prepared, &[], false, now).await?;
    }
    Ok(processed)
}

/// Runs `StatusPageOwner:SendAnnouncementCreatedEmail`: each announcement's recipients planned,
/// the announcement taken, then they are told of their status page.
async fn run_announcements(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let pool = &deps.pool;
    let announcements = source(
        K::StatusPageAnnouncementCreated,
        "StatusPageAnnouncement",
        None,
        TOLD,
    );
    let mut processed = 0u64;
    for row in due_rows(pool, &announcements, now).await? {
        if deadline.has_passed() {
            break;
        }
        processed = processed.saturating_add(1);
        let notice = Notice::of(
            K::StatusPageAnnouncementCreated,
            row.project_id,
            row.id,
            row.id,
        );
        let recipients = announcement_recipients(pool, row.project_id, row.id)
            .await
            .map_err(failed)?;
        let prepared = match prepare_announcement(deps, &notice, &recipients).await {
            Ok(Some(prepared)) => prepared,
            Ok(None) => {
                take(pool, &announcements, &row, now).await?;
                continue;
            }
            Err(error) => {
                tracing::error!(
                    announcement_id = %row.id,
                    error = %error,
                    "an announcement could not be read; the next run tries again"
                );
                one_failed("announcements", &error);
                continue;
            }
        };
        let users: Vec<Uuid> = recipients
            .iter()
            .map(|recipient| recipient.user_id)
            .collect();
        let is_project_owners =
            !recipients.is_empty() && recipients.iter().all(|recipient| !recipient.is_owner);
        plan(pool, &notice, &users, is_project_owners, false, now)
            .await
            .map_err(failed)?;
        if take(pool, &announcements, &row, now).await? {
            tell(deps, &notice, &prepared, &[], false, now).await?;
        }
    }
    Ok(processed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executors::owner_added::OWNER_ADDED_SPECS;
    use crate::owner_dispatch::{all_owner_notification_jobs, OwnerTablePredicate};
    use crate::test_helpers::{capture_mail_service, seed_row, test_deps};
    use chrono::Duration as ChronoDuration;
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    use std::time::Duration;

    /// What each owner job reads, as the dispatcher would say it. The reminders of open records
    /// are read by `ou_domain_incidents`, by the time that they are due.
    fn read_by_the_jobs() -> BTreeMap<&'static str, BTreeSet<String>> {
        let of = |table: &str, predicates: &[OwnerTablePredicate]| -> Vec<String> {
            let said = |predicate| format!("{table}: {predicate:?}");
            predicates.iter().map(said).collect()
        };
        let mut read: BTreeMap<&'static str, BTreeSet<String>> = BTreeMap::new();
        for job in EVENT_JOBS {
            for source in job.sources {
                let column = source.told_column;
                let due = match (source.held, source.only_published) {
                    (true, _) => vec![
                        OwnerTablePredicate::CreatedBeforeHold { column },
                        OwnerTablePredicate::HeldBeforeMax,
                    ],
                    (_, true) => vec![OwnerTablePredicate::PublishedBoolColumnFalse { column }],
                    _ => vec![OwnerTablePredicate::BoolColumnFalse { column }],
                };
                read.entry(job.name)
                    .or_default()
                    .extend(of(source.table, &due));
            }
        }
        for (name, kind) in [
            (
                "IncidentEpisodeOwner:SendIncidentAddedEmail",
                K::IncidentEpisodeIncidentAdded,
            ),
            (
                "AlertEpisodeOwner:SendAlertAddedEmail",
                K::AlertEpisodeAlertAdded,
            ),
        ] {
            let (table, _, _, column) = member_columns(kind);
            let due = of(table, &[OwnerTablePredicate::BoolColumnFalse { column }]);
            read.entry(name).or_default().extend(due);
        }
        let told = [OwnerTablePredicate::BoolColumnFalse { column: TOLD }];
        read.entry("StatusPageOwner:SendAnnouncementCreatedEmail")
            .or_default()
            .extend(of("StatusPageAnnouncement", &told));
        for job in OWNER_ADDED_SPECS {
            let owners = read.entry(job.job_name).or_default();
            owners.extend(of(job.owner_user_table, &told));
            owners.extend(of(job.owner_team_table, &told));
        }
        read
    }

    /// An owner job runs when the dispatcher finds something for it (#12153): of what it reads
    /// and the dispatcher does not look for, nobody would be told.
    #[test]
    fn the_dispatcher_looks_for_exactly_what_each_job_reads() {
        let read = read_by_the_jobs();
        let mut looked_for = BTreeSet::new();
        for job in all_owner_notification_jobs() {
            if job
                .job_name
                .ends_with(":SendUnresolvedReminderNotification")
            {
                continue;
            }
            let probes = job.probes.iter();
            let probes: BTreeSet<String> = probes
                .map(|probe| format!("{}: {:?}", probe.table_name, probe.predicate))
                .collect();
            assert_eq!(
                read.get(job.job_name.as_str()),
                Some(&probes),
                "{}",
                job.job_name
            );
            looked_for.insert(job.job_name);
        }
        for name in read.keys() {
            assert!(looked_for.contains(*name), "nothing starts {name}");
        }
    }

    /// Whoever adds an owner, or a note, writes that its owners are not told yet (#9681, #9758):
    /// a job reads each such column.
    #[test]
    fn a_job_reads_every_column_that_says_whether_owners_were_told() {
        // `DataSecurity:NotifyOwners` is queued with the issues it tells of.
        let told_otherwise = [("DataSecurityIssue", "isOwnerNotified")];
        let read: BTreeSet<String> = read_by_the_jobs().into_values().flatten().collect();
        let mut columns = 0;
        for table in ou_schema_ir::pg_tables() {
            let told = table.columns().iter().map(|column| column.name);
            for column in told.filter(|name| name.starts_with("isOwnerNotified")) {
                columns += 1;
                let named = format!("{column:?}");
                let is_read = |read: &String| {
                    read.starts_with(&format!("{}: ", table.table_name)) && read.contains(&named)
                };
                assert!(
                    read.iter().any(is_read)
                        || told_otherwise.contains(&(table.table_name, column)),
                    "no job reads {}.{column}",
                    table.table_name
                );
            }
        }
        assert!(columns > 100, "{columns}");
    }

    #[tokio::test]
    async fn live_resume_gives_up_deleted_records_and_reads_episode_batches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let old_at = now - ChronoDuration::hours(2);
        let proj_id = Uuid::parse_str(
            &seed_row(&pool, "", "Project", json!({ "name": "ResumeEventsProj" })).await?,
        )?;
        let pid_str = proj_id.to_string();
        let user_id = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({ "email": "evres@example.com", "name": "EvRes" }),
            )
            .await?,
        )?;
        let team_id = seed_row(&pool, &pid_str, "Team", json!({ "name": "Ops" })).await?;
        seed_row(
            &pool,
            &pid_str,
            "TeamMember",
            json!({ "teamId": team_id, "userId": user_id, "hasAcceptedInvitation": true }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "UserEmail",
            json!({ "userId": user_id, "email": "evres@example.com", "verificationCode": "1", "isVerified": true }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "UserNotificationSetting",
            json!({
                "userId": user_id,
                "eventType": crate::user_notifications::EVENT_INCIDENT_ADDED_TO_EPISODE,
                "alertByEmail": true
            }),
        )
        .await?;

        let (mail_svc, sent_emails) = capture_mail_service(&pool, false);
        let deps = test_deps(pool.clone()).with_mail_service(mail_svc);
        let deadline = JobDeadline::with_timeout(Duration::from_secs(30));

        // 1. Deleted/missing incident -> resume invokes give_up (marks Pending -> Failed, feedStatus -> NotWritten)
        let missing_id = Uuid::new_v4();
        let d_gone = seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": OwnerNotificationKind::IncidentCreated.as_str(),
                "resourceId": missing_id,
                "eventId": missing_id,
                "occurrence": 1,
                "userId": user_id,
                "isProjectOwner": false,
                "status": "Pending",
                "attempts": 1,
                "attemptedAt": old_at,
                "feedStatus": "Pending"
            }),
        )
        .await?;
        let taken = resume(
            &deps,
            &[OwnerNotificationKind::IncidentCreated],
            now,
            &deadline,
        )
        .await?;
        assert_eq!(taken, 0);
        let (st_gone, feed_gone): (String, String) = sqlx::query_as(
            r#"SELECT "status", "feedStatus" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&d_gone)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_gone, "Failed");
        assert_eq!(feed_gone, "NotWritten");

        // 2. Episode batch resume exercises episodes::read_batch & prepare_batch
        let sev_id = seed_row(
            &pool,
            &pid_str,
            "IncidentSeverity",
            json!({ "name": "Sev1", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let state_id = seed_row(
            &pool,
            &pid_str,
            "IncidentState",
            json!({ "name": "Open", "color": "#f59e0b", "order": 1 }),
        )
        .await?;
        let inc_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Incident",
                json!({
                    "title": "DB Read Spike",
                    "incidentNumber": 21,
                    "incidentSeverityId": sev_id,
                    "currentIncidentStateId": state_id
                }),
            )
            .await?,
        )?;
        let ep_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "IncidentEpisode",
                json!({
                    "title": "Storage Degradation",
                    "episodeNumber": 5,
                    "incidentSeverityId": sev_id,
                    "currentIncidentStateId": state_id
                }),
            )
            .await?,
        )?;
        let member_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "IncidentEpisodeMember",
                json!({
                    "incidentEpisodeId": ep_id,
                    "incidentId": inc_id,
                    "addedBy": "rule",
                    "isFirstMembership": true,
                    "isOwnerNotifiedOfIncidentAdded": true
                }),
            )
            .await?,
        )?;
        let d_batch = seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": OwnerNotificationKind::IncidentEpisodeIncidentAdded.as_str(),
                "resourceId": ep_id,
                "eventId": member_id,
                "occurrence": 1,
                "userId": user_id,
                "isProjectOwner": false,
                "status": "Pending",
                "attempts": 1,
                "attemptedAt": old_at,
                "feedStatus": "Pending"
            }),
        )
        .await?;
        let taken_batch = resume(
            &deps,
            &[OwnerNotificationKind::IncidentEpisodeIncidentAdded],
            now,
            &deadline,
        )
        .await?;
        assert_eq!(taken_batch, 1);
        notices_on_their_way::finish().await;
        assert_eq!(sent_emails.lock().await.len(), 1);
        let st_batch: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&d_batch)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_batch, "Sent");

        // 3. give_up_owner directly
        let d_owner = seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": OwnerNotificationKind::IncidentCreated.as_str(),
                "resourceId": inc_id,
                "eventId": inc_id,
                "occurrence": 1,
                "userId": user_id,
                "isProjectOwner": false,
                "status": "Pending",
                "attempts": 1,
                "attemptedAt": old_at,
                "feedStatus": "NotWritten"
            }),
        )
        .await?;
        let notice = Notice::of(
            OwnerNotificationKind::IncidentCreated,
            proj_id,
            inc_id,
            inc_id,
        );
        give_up_owner(&pool, &notice, user_id, now).await;
        let st_owner: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&d_owner)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_owner, "Failed");

        // Unknown job name returns error
        assert!(run(&deps, "Unknown:OwnerJob", &deadline, now)
            .await
            .is_err());

        Ok(())
    }
}
