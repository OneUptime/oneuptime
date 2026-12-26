//! `XcpNg:WarnExpiringApiTokens`: an Xen Orchestra API token's life, as Node's
//! `XcpNgApiTokenExpiry` and `XcpNgApiTokenExpiryNotice` told of it (#10996, #11316).
//!
//! Xen Orchestra forgets an API token the moment it expires, so the first sign would be
//! alarms and backups going quiet. Every hour, each saved token that expires within two
//! weeks (`XCP_NG_API_TOKEN_WARNING_DAYS`) is told of at two steps - two weeks before, and on
//! its last day - each once: on the feed of every pool a probe reads through the connection,
//! and to the owners of those pools (the project's owners in their place when the pools have
//! none) by email, and by SMS, a call or push as their notification setting has it, with the
//! expiry in their own zone and on their own clock and a link that opens Edit Connection.
//!
//! Once per step: what was told is kept on the connection (`apiTokenExpiryWarnedAt`), taken
//! by a compare-and-set on it and on the expiry as read, so of two runs one tells, and a token
//! replaced since it was read is not told of. Whom to tell is written first
//! (`OwnerNotificationDelivery`, kind `XcpNgApiTokenExpiring`, its occurrence the minute the
//! token expires and the step), so a run that stops part way leaves its people to the next,
//! which tells them first - unless the token was replaced, renewed, removed or let expire
//! meanwhile, which gives them up. A token renewed in Xen Orchestra (a later expiry) forgets
//! what was told ([`record_xcp_ng_token_expiry_from_probe`]).

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_markdown::FeedMarkdown;
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable, RED_500, YELLOW_500};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::owner_notifications::resolve_project_owner_user_ids;
use ou_workers::executors::support::failed;
use ou_workers::node_dates::{dates_in_timezones, prefers_twelve_hour};
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Catalog job name overridden by this module.
pub const XCP_NG_WARN_EXPIRING_TOKENS_JOB: &str = "XcpNg:WarnExpiringApiTokens";

/// The kind of the deliveries (`OwnerNotificationKind.XcpNgApiTokenExpiring`).
pub const NOTICE_KIND: &str = "XcpNgApiTokenExpiring";

/// The notification setting a notice is sent by
/// (`SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION`).
pub const NOTICE_EVENT_TYPE: &str =
    "Send notification when the API token of an XCP-ng connection reading my pools is about to expire";

/// The email template a notice is written with (`EmailTemplateType.XcpNgApiTokenExpiring`).
pub const NOTICE_EMAIL_TEMPLATE: &str = "XcpNgApiTokenExpiring.hbs";

/// `XCP_NG_API_TOKEN_WARNING_DAYS`: how long before it expires a token is first told of.
pub const WARNING_DAYS: i64 = 14;

/// `MOST_POOLS_NAMED`: the most pools the email lists by name; the rest are counted.
pub const MOST_POOLS_NAMED: usize = 10;

/// `XCP_NG_EDIT_CONNECTION_QUERY_NAME` and `_VALUE`: the query that opens Edit Connection.
pub const EDIT_CONNECTION_QUERY: &str = "edit=connection";

/// A run that stopped part way is taken up after this long (`RESUME_AFTER_MINUTES`).
pub const RESUME_AFTER_MINUTES: i64 = 2;

/// A person three runs set out to tell and did not is not told (`ATTEMPTS_AT_MOST`).
pub const ATTEMPTS_AT_MOST: i32 = 3;

/// At most this many notices are taken up a run (`TAKEN_UP_PER_RUN_AT_MOST`).
pub const TAKEN_UP_PER_RUN_AT_MOST: i64 = 100;

/// An XCP-ng pool's feed (`XcpNgPoolFeed`).
const XCP_NG_POOL_FEED: FeedTable = FeedTable {
    table: "XcpNgPoolFeed",
    record_column: "xcpNgPoolId",
    event_type_column: "xcpNgPoolFeedEventType",
};

/// `XcpNgPoolFeedEventType.XcpNgPoolUpdated`: what a token's line is filed as.
const POOL_UPDATED: &str = "XcpNgPoolUpdated";

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const MINUTE_MS: i64 = 60 * 1000;

/// The two steps a token is told of, each once (`XcpNgApiTokenExpiryStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TokenExpiryStage {
    /// Two weeks before it expires.
    TwoWeeks = 1,
    /// Its last day: less than 24 hours to go.
    LastDay = 2,
}

/// `getDaysUntil`: days from `now` to `at`, rounded up, never below 0.
pub fn days_until(at: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
    let millis = (at - now).num_milliseconds();
    if millis <= 0 {
        return 0;
    }
    (millis + DAY_MS - 1) / DAY_MS
}

/// `getDueApiTokenStep`: the step a token's expiry calls for at `now` - its last day, then the
/// two weeks before it; none further off, or once it expired.
pub fn due_step(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> Option<TokenExpiryStage> {
    let left = (expires_at - now).num_milliseconds();
    if left <= 0 {
        return None;
    }
    if left <= DAY_MS {
        return Some(TokenExpiryStage::LastDay);
    }
    (left <= WARNING_DAYS * DAY_MS).then_some(TokenExpiryStage::TwoWeeks)
}

/// `getToldApiTokenStep`: the step its people were last told of, read from when they were.
pub fn told_step(
    expires_at: DateTime<Utc>,
    warned_at: Option<DateTime<Utc>>,
) -> Option<TokenExpiryStage> {
    let warned_at = warned_at?;
    Some(if warned_at >= expires_at - ChronoDuration::days(1) {
        TokenExpiryStage::LastDay
    } else {
        TokenExpiryStage::TwoWeeks
    })
}

/// `getApiTokenStepToTell`: the step to tell of at `now`: one is due, and comes after the
/// last told.
pub fn due_token_expiry_stage(
    expires_at: DateTime<Utc>,
    warned_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<TokenExpiryStage> {
    let due = due_step(expires_at, now)?;
    match told_step(expires_at, warned_at) {
        Some(told) if told >= due => None,
        _ => Some(due),
    }
}

/// `getApiTokenNoticeOccurrence`: a step of a token as its notice's occurrence - the minute it
/// expires and the step. A token renewed or replaced is a notice of its own; so is each step.
pub fn notice_occurrence(expires_at: DateTime<Utc>, step: TokenExpiryStage) -> i32 {
    let minute = expires_at.timestamp_millis().div_euclid(MINUTE_MS);
    i32::try_from(minute * 10 + step as i64).unwrap_or(i32::MAX)
}

/// `readApiTokenNoticeOccurrence`: the minute a notice's token expires, and its step.
pub fn read_notice_occurrence(occurrence: i32) -> (i64, TokenExpiryStage) {
    let step = if occurrence.rem_euclid(10) == TokenExpiryStage::LastDay as i32 {
        TokenExpiryStage::LastDay
    } else {
        TokenExpiryStage::TwoWeeks
    };
    (i64::from(occurrence.div_euclid(10)), step)
}

/// `isSameApiTokenExpiry`: whether a token's expiry is the one an occurrence is of.
pub fn is_same_expiry(expires_at: Option<DateTime<Utc>>, occurrence: i32) -> bool {
    expires_at.is_some_and(|at| {
        at.timestamp_millis().div_euclid(MINUTE_MS) == read_notice_occurrence(occurrence).0
    })
}

/// `getApiTokenExpiryFeedLine`: the line on the feed of every pool read through the
/// connection, and what it says beside.
pub fn feed_line(
    connection_name: &str,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> (String, String) {
    let days = days_until(expires_at, now).to_string();
    let date = expires_at.format("%Y-%m-%d").to_string();
    let name = FeedMarkdown::code(connection_name);
    let builder = FeedMarkdown::builder()
        .lit("⏳ The Xen Orchestra API token of ")
        .markdown(&name);
    let line = if (expires_at - now).num_milliseconds() <= DAY_MS {
        builder
            .lit(" expires within a day, on ")
            .text(&date)
            .lit(". Metrics keep coming without it; alarms and backups need it.")
            .build()
    } else {
        // More than a day left is two days or more: never "in 1 day".
        builder
            .lit(" expires on ")
            .text(&date)
            .lit(", in ")
            .text(&days)
            .lit(" days. Metrics keep coming without it; alarms and backups need it.")
            .build()
    };
    let command = FeedMarkdown::code("xo-cli create-token");
    let more = FeedMarkdown::builder()
        .lit("Create a new token for the read-only user in Xen Orchestra - in its user settings, or with ")
        .markdown(&command)
        .lit(" - and paste it into API Token with Edit Connection on the connection's page in OneUptime (XCP-ng, then Connections).")
        .build();
    (line.to_string(), more.to_string())
}

/// `getEditConnectionLink`: the connection's page in the Dashboard, opening Edit Connection.
pub fn edit_connection_link(base_url: &str, project_id: Uuid, connection_id: Uuid) -> String {
    format!(
        "{}/dashboard/{project_id}/xcp-ng/connections/{connection_id}?{EDIT_CONNECTION_QUERY}",
        base_url.trim_end_matches('/')
    )
}

/// What a notice says (`XcpNgApiTokenExpiryNoticeFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeFacts {
    /// The connection.
    pub connection_id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub connection_name: String,
    /// The project's name.
    pub project_name: String,
    /// When the token expires.
    pub expires_at: DateTime<Utc>,
    /// The step told of.
    pub step: TokenExpiryStage,
    /// When it is told.
    pub now: DateTime<Utc>,
    /// The pools the connection reads, by name, in the order to list them.
    pub pool_names: Vec<String>,
    /// The connection's page, opening Edit Connection.
    pub edit_connection_link: String,
}

/// Whom one notice is to: their zone and clock, and why they are told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoticeRecipient {
    /// Their time zone, when they set one.
    pub timezone: Option<String>,
    /// Their clock, when they chose one.
    pub clock_format: Option<String>,
    /// An owner of one of the pools; not one of the project's owners told in their place.
    pub is_owner: bool,
}

/// `getWhenLabel`: how far off it is, in words that do not change with the reader's zone.
pub fn when_label(facts: &NoticeFacts) -> String {
    if facts.step == TokenExpiryStage::LastDay {
        return "within a day".to_string();
    }
    let days = days_until(facts.expires_at, facts.now).max(1);
    format!("in {days} {}", if days == 1 { "day" } else { "days" })
}

/// `getTitle`: "The Xen Orchestra API token of Paris XO expires in 14 days".
pub fn title(facts: &NoticeFacts) -> String {
    format!(
        "The Xen Orchestra API token of {} expires {}",
        facts.connection_name,
        when_label(facts)
    )
}

/// `getEmailSubject`: the title with no brace, so a name never makes a template expression.
pub fn email_subject(facts: &NoticeFacts) -> String {
    format!(
        "[XCP-ng] The Xen Orchestra API token of {} expires {}",
        facts.connection_name.replace(['{', '}'], ""),
        when_label(facts)
    )
}

/// `getExpiryTimeText`: when it expires, in the reader's zone (UTC when they set none) and
/// on their clock.
pub fn expiry_time_text(expires_at: DateTime<Utc>, recipient: &NoticeRecipient) -> String {
    let zone = recipient.timezone.as_deref().unwrap_or("UTC");
    dates_in_timezones(
        expires_at,
        &[zone],
        prefers_twelve_hour(recipient.clock_format.as_deref()),
    )
    .join(", ")
}

/// `getExpiryTimeHtml`: the same for the email, in the zones every owner email shows a reader
/// who set none, one a line.
pub fn expiry_time_html(expires_at: DateTime<Utc>, recipient: &NoticeRecipient) -> String {
    let zones: Vec<&str> = recipient.timezone.iter().map(String::as_str).collect();
    dates_in_timezones(
        expires_at,
        &zones,
        prefers_twelve_hour(recipient.clock_format.as_deref()),
    )
    .join("<br/>")
}

/// `getExpirySentence`: the line every short channel opens with.
pub fn expiry_sentence(facts: &NoticeFacts, recipient: &NoticeRecipient) -> String {
    format!(
        "XCP-ng connection {}: its Xen Orchestra API token expires {}, on {}.",
        facts.connection_name,
        when_label(facts),
        expiry_time_text(facts.expires_at, recipient)
    )
}

/// `getWhatStopsSentence`: what stops without it, and what does not.
pub const WHAT_STOPS: &str =
    "Metrics keep coming without it; alarms, backups and missing patches stop.";

/// `buildContent`: the notice to `recipient`, for each channel.
pub fn notice_request(
    facts: &NoticeFacts,
    recipient: &NoticeRecipient,
    user_id: Uuid,
) -> SendUserNotificationRequest {
    let sentence = expiry_sentence(facts, recipient);
    let listed: Vec<&String> = facts.pool_names.iter().take(MOST_POOLS_NAMED).collect();
    let not_listed = facts.pool_names.len() - listed.len();
    let mut vars = Map::new();
    vars.insert("connectionName".to_string(), json!(facts.connection_name));
    vars.insert("projectName".to_string(), json!(facts.project_name));
    vars.insert("whenLabel".to_string(), json!(when_label(facts)));
    vars.insert(
        "expiresAt".to_string(),
        json!(expiry_time_html(facts.expires_at, recipient)),
    );
    vars.insert("poolNames".to_string(), json!(listed));
    vars.insert(
        "hasPools".to_string(),
        json!(if listed.is_empty() { "" } else { "true" }),
    );
    vars.insert(
        "morePoolsLabel".to_string(),
        json!(if not_listed > 0 {
            format!(
                "and {not_listed} more {}",
                if not_listed == 1 { "pool" } else { "pools" }
            )
        } else {
            String::new()
        }),
    );
    vars.insert(
        "editConnectionLink".to_string(),
        json!(facts.edit_connection_link),
    );
    if facts.step == TokenExpiryStage::LastDay {
        vars.insert("isLastDay".to_string(), json!("true"));
    }
    if recipient.is_owner {
        vars.insert("isOwner".to_string(), json!("true"));
    }
    SendUserNotificationRequest {
        project_id: facts.project_id,
        user_id,
        event_type: NOTICE_EVENT_TYPE.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: email_subject(facts),
            is_subject_literal: true,
            template_type: Some(NOTICE_EMAIL_TEMPLATE.to_string()),
            vars,
            body: None,
            language: None,
        },
        sms_message: build_notification_sms(&format!(
            "{sentence} {WHAT_STOPS} Enter a new token with Edit Connection: {}",
            facts.edit_connection_link
        )),
        call_message: format!(
            "This is a message from OneUptime. {sentence} {WHAT_STOPS} Create a new read-only token in Xen Orchestra, and enter it with Edit Connection on the connection's page in the OneUptime Dashboard. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        ),
        push_title: title(facts),
        push_body: format!("{sentence} Tap to enter a new token."),
        push_url: Some(facts.edit_connection_link.clone()),
        // WhatsApp delivers only templates Meta approved, and none says this.
        whatsapp: None,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(facts.project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        },
    }
}

/// Persists `apiTokenExpiresAt` reported by a probe collection or connection test, and clears
/// `apiTokenExpiryWarnedAt` whenever the token was renewed (new expiry > stored expiry).
///
/// Wire into `ou-workers/src/consumers/probe_ingest_queues.rs` when ingesting
/// `ProbeIngestQueueKind::XcpNgCollection` / `XcpNgTest` reports containing `summary.apiToken.expiresAt`.
pub async fn record_xcp_ng_token_expiry_from_probe(
    pool: &PgPool,
    connection_id: Uuid,
    reported_expires_at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let existing: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
        r#"SELECT "apiTokenExpiresAt"
           FROM "XcpNgConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    let Some(stored_expires_at) = existing else {
        return Ok(false);
    };

    let renewed = match stored_expires_at {
        Some(prev) => reported_expires_at > prev,
        None => true,
    };

    if renewed {
        sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiresAt" = $2,
                   "apiTokenExpiryWarnedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(reported_expires_at)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiresAt" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(reported_expires_at)
        .execute(pool)
        .await?;
    }
    Ok(true)
}

/// `findPoolsReadByConnection`: the pools a probe reads through the connection, by name.
async fn pools_read_by_connection(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name"
           FROM "XcpNgPool"
           WHERE "projectId" = $1
             AND "xcpNgConnectionId" = $2
             AND "collectionMethod" = 'Probe'
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC"#,
    )
    .bind(project_id)
    .bind(connection_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| (id, name.unwrap_or_default()))
        .collect())
}

/// `findOwnersOfPools`: the pools' owner users, and the accepted members of their owner
/// teams, each once.
async fn owners_of_pools(
    pool: &PgPool,
    project_id: Uuid,
    pool_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if pool_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut owners: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT o."userId"
           FROM "XcpNgPoolOwnerUser" o
           JOIN "User" u ON u."_id" = o."userId" AND u."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."xcpNgPoolId" = ANY($2) AND o."deletedAt" IS NULL
           ORDER BY o."createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(pool_ids)
    .fetch_all(pool)
    .await?;
    let members: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT tm."userId"
           FROM "XcpNgPoolOwnerTeam" pot
           JOIN "TeamMember" tm ON tm."teamId" = pot."teamId"
           JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
           WHERE pot."projectId" = $1
             AND pot."xcpNgPoolId" = ANY($2)
             AND pot."deletedAt" IS NULL
             AND tm."hasAcceptedInvitation" = TRUE
             AND tm."deletedAt" IS NULL
           ORDER BY pot."createdAt" DESC, tm."createdAt" ASC"#,
    )
    .bind(project_id)
    .bind(pool_ids)
    .fetch_all(pool)
    .await?;
    owners.extend(members);
    let mut seen = std::collections::HashSet::new();
    owners.retain(|owner| seen.insert(*owner));
    Ok(owners)
}

/// Resolved target recipients `(user_ids, is_project_owner_fallback, pool_ids_and_names)`.
pub type XcpNgExpiryTargets = (Vec<Uuid>, bool, Vec<(Uuid, String)>);

/// `planForOwnersOf`'s whom: the owners of the pools a probe reads through `connection_id`,
/// or, when they have none, the project's owners in their place.
pub async fn resolve_xcp_ng_token_expiry_targets(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<XcpNgExpiryTargets, sqlx::Error> {
    let pools = pools_read_by_connection(pool, project_id, connection_id).await?;
    let pool_ids: Vec<Uuid> = pools.iter().map(|(id, _)| *id).collect();
    let owners = owners_of_pools(pool, project_id, &pool_ids).await?;
    if !owners.is_empty() {
        return Ok((owners, false, pools));
    }
    let project_owners = resolve_project_owner_user_ids(pool, project_id).await?;
    Ok((project_owners, true, pools))
}

/// A notice's people: those this run is to tell, each with their delivery row when it was
/// written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    /// The connection's project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// The token's expiry and the step (`getApiTokenNoticeOccurrence`).
    pub occurrence: i32,
    /// Whether they are the project's owners, told in the pools' owners' place.
    pub is_project_owners: bool,
    /// Whom to tell, in order, with their row.
    pub to_tell: Vec<(Option<Uuid>, Uuid)>,
}

/// `OwnerNotificationDeliveries.plan`: whom to tell, written down before anyone is; a person
/// told of this step of this token already is not told again. Never fails: should whom to
/// tell not be written, they are told without it, and a stop part way loses the rest.
pub async fn plan(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    occurrence: i32,
    owners: &[Uuid],
    is_project_owners: bool,
    now: DateTime<Utc>,
) -> Delivery {
    let mut people: Vec<Uuid> = Vec::new();
    for owner in owners {
        if !people.contains(owner) {
            people.push(*owner);
        }
    }
    let mut delivery = Delivery {
        project_id,
        connection_id,
        occurrence,
        is_project_owners,
        to_tell: Vec::new(),
    };
    if people.is_empty() {
        return delivery;
    }
    match write_owners_to_tell(pool, &delivery, &people, now).await {
        Ok(pending) => delivery.to_tell = pending,
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                connection_id = %connection_id,
                error = %err,
                "Could not write whom {NOTICE_KIND} {connection_id} is to tell. Telling them without: a stop part way loses the rest."
            );
            delivery.to_tell = people.iter().map(|person| (None, *person)).collect();
        }
    }
    delivery
}

/// `writeOwnersToTell`: a row for each person not told yet, and the rows of those still to be
/// told, in the order the people were given.
async fn write_owners_to_tell(
    pool: &PgPool,
    delivery: &Delivery,
    people: &[Uuid],
    now: DateTime<Utc>,
) -> Result<Vec<(Option<Uuid>, Uuid)>, sqlx::Error> {
    let mut sorted = people.to_vec();
    sorted.sort();
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
               ("projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
                "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "version",
                "createdByActorType")
           SELECT $1, $2, $3, $3, $4, owner, $5, 'Pending', 1, $6, NULL, 1, 'System'
           FROM UNNEST($7::uuid[]) AS owner
           ORDER BY owner
           ON CONFLICT ("kind", "eventId", "occurrence", "userId") DO NOTHING"#,
    )
    .bind(delivery.project_id)
    .bind(NOTICE_KIND)
    .bind(delivery.connection_id)
    .bind(delivery.occurrence)
    .bind(delivery.is_project_owners)
    .bind(now)
    .bind(&sorted)
    .execute(pool)
    .await?;
    let rows = sqlx::query(
        r#"SELECT "_id", "userId" FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "status" = 'Pending'
             AND "userId" = ANY($4)
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(NOTICE_KIND)
    .bind(delivery.connection_id)
    .bind(delivery.occurrence)
    .bind(&sorted)
    .fetch_all(pool)
    .await?;
    let mut pending = Vec::with_capacity(rows.len());
    for row in rows {
        pending.push((
            Some(row.try_get::<Uuid, _>("_id")?),
            row.try_get::<Uuid, _>("userId")?,
        ));
    }
    let rank = |user: &Uuid| people.iter().position(|p| p == user).unwrap_or(usize::MAX);
    pending.sort_by_key(|(_, user)| rank(user));
    Ok(pending)
}

/// `startTelling`: this run tells the person of the row, unless another run took it.
async fn start_telling(
    pool: &PgPool,
    row_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let started = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = 'Sending', "attemptedAt" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = 'Pending'"#,
    )
    .bind(row_id)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(started.rows_affected() == 1)
}

/// `finishTelling`: how telling the person ended.
async fn finish_telling(
    pool: &PgPool,
    row_id: Uuid,
    status: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = $2, "attemptedAt" = $3, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = 'Sending'"#,
    )
    .bind(row_id)
    .bind(status)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// `giveUpTelling`: the people of the rows are not told.
async fn give_up_telling(
    pool: &PgPool,
    row_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    if row_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = 'Failed', "attemptedAt" = $2, "updatedAt" = NOW()
           WHERE "_id" = ANY($1) AND "status" = 'Pending'"#,
    )
    .bind(row_ids)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// A person's zone and clock, as their times are written.
async fn recipient_of(
    pool: &PgPool,
    user_id: Uuid,
    is_owner: bool,
) -> Result<NoticeRecipient, sqlx::Error> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "timezone", "clockFormat" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    let (timezone, clock_format) = row.unwrap_or_default();
    Ok(NoticeRecipient {
        timezone: timezone.filter(|zone| !zone.trim().is_empty()),
        clock_format: clock_format.filter(|clock| !clock.trim().is_empty()),
        is_owner,
    })
}

/// One person told: their setting seeded first for one who joined before it existed, then the
/// notice sent on every channel it has on, in their own zone and on their own clock.
async fn send_notice(
    pool: &PgPool,
    service: &UserNotificationService,
    delivery: &Delivery,
    facts: &NoticeFacts,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    UserNotificationService::ensure_default_email_notification_setting(
        pool,
        facts.project_id,
        user_id,
        NOTICE_EVENT_TYPE,
    )
    .await?;
    let recipient = recipient_of(pool, user_id, !delivery.is_project_owners).await?;
    service
        .start_user_notification(&notice_request(facts, &recipient, user_id))
        .await?;
    Ok(())
}

/// `tell`: each person of the delivery told of the step, once; one person's failure is
/// nobody else's. Returns how many were told.
pub async fn tell(deps: &ExecutorDeps, delivery: &Delivery, facts: &NoticeFacts) -> u64 {
    let service = UserNotificationService::from_executor_deps(deps);
    let mut told = 0u64;
    for (row_id, user_id) in &delivery.to_tell {
        if let Some(row_id) = row_id {
            match start_telling(&deps.pool, *row_id, Utc::now()).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    tracing::error!(
                        connection_id = %facts.connection_id,
                        user_id = %user_id,
                        error = %err,
                        "Could not say that this run is telling an owner of {NOTICE_KIND}. They are told by a later run."
                    );
                    continue;
                }
            }
        }
        let sent = send_notice(&deps.pool, &service, delivery, facts, *user_id).await;
        if let Err(err) = &sent {
            tracing::error!(
                connection_id = %facts.connection_id,
                user_id = %user_id,
                error = %err,
                "Telling an owner of {NOTICE_KIND} failed"
            );
        }
        let is_sent = sent.is_ok();
        if let Some(row_id) = row_id {
            let status = if is_sent { "Sent" } else { "Failed" };
            if let Err(err) = finish_telling(&deps.pool, *row_id, status, Utc::now()).await {
                tracing::error!(
                    connection_id = %facts.connection_id,
                    user_id = %user_id,
                    error = %err,
                    "Could not record how telling an owner of {NOTICE_KIND} ended. They are not told again."
                );
            }
        }
        if is_sent {
            told += 1;
        }
    }
    told
}

/// `writeFeedLines`: the line on the feed of every pool read through the connection.
async fn write_feed_lines(
    deps: &ExecutorDeps,
    project_id: Uuid,
    connection_name: &str,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
    pools: &[(Uuid, String)],
) {
    let (line, more) = feed_line(connection_name, expires_at, now);
    let color = if due_step(expires_at, now) == Some(TokenExpiryStage::LastDay) {
        RED_500
    } else {
        YELLOW_500
    };
    for (pool_id, _) in pools {
        create_feed_item(
            &deps.service,
            XCP_NG_POOL_FEED,
            FeedItem {
                record_id: pool_id.to_string(),
                project_id: project_id.to_string(),
                event_type: POOL_UPDATED.to_string(),
                feed_info_in_markdown: line.clone(),
                more_information_in_markdown: Some(more.clone()),
                display_color: Some(color.to_string()),
                user_id: None,
                posted_at: None,
                extra: Map::new(),
            },
        )
        .await;
    }
}

/// A connection as the job reads it (`API_TOKEN_CONNECTION_SELECT`).
#[derive(Debug, Clone)]
struct TokenConnection {
    id: Uuid,
    project_id: Uuid,
    name: String,
    project_name: String,
    is_api_token_set: bool,
    expires_at: Option<DateTime<Utc>>,
    warned_at: Option<DateTime<Utc>>,
}

const CONNECTION_COLUMNS: &str = r#"c."_id", c."projectId", c."name", p."name" AS "projectName",
       COALESCE(c."isApiTokenSet", FALSE) AS "isApiTokenSet", c."apiTokenExpiresAt",
       c."apiTokenExpiryWarnedAt""#;

fn connection_of(row: &sqlx::postgres::PgRow) -> Result<TokenConnection, sqlx::Error> {
    Ok(TokenConnection {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        name: row
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default(),
        project_name: row
            .try_get::<Option<String>, _>("projectName")?
            .unwrap_or_default(),
        is_api_token_set: row.try_get("isApiTokenSet")?,
        expires_at: row.try_get("apiTokenExpiresAt")?,
        warned_at: row.try_get("apiTokenExpiryWarnedAt")?,
    })
}

/// `findApiTokensExpiringSoon`: the Xen Orchestra connections whose saved token expires
/// between `now` and two weeks from it.
async fn expiring_soon(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<TokenConnection>, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {CONNECTION_COLUMNS}
           FROM "XcpNgConnection" c
           LEFT JOIN "Project" p ON p."_id" = c."projectId"
           WHERE c."deletedAt" IS NULL
             AND c."connectionType" = 'XenOrchestra'
             AND c."isApiTokenSet" = TRUE
             AND c."apiTokenExpiresAt" BETWEEN $1 AND $2
           ORDER BY c."createdAt" DESC"#
    )))
    .bind(now)
    .bind(now + ChronoDuration::days(WARNING_DAYS))
    .fetch_all(pool)
    .await?;
    rows.iter().map(connection_of).collect()
}

/// One connection, as the job reads it.
async fn connection_by_id(
    pool: &PgPool,
    connection_id: Uuid,
) -> Result<Option<TokenConnection>, sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {CONNECTION_COLUMNS}
           FROM "XcpNgConnection" c
           LEFT JOIN "Project" p ON p."_id" = c."projectId"
           WHERE c."_id" = $1 AND c."deletedAt" IS NULL"#
    )))
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(connection_of).transpose()
}

/// `getFacts`: what a notice of `step` of the connection's token says.
fn facts_of(
    deps: &ExecutorDeps,
    connection: &TokenConnection,
    expires_at: DateTime<Utc>,
    step: TokenExpiryStage,
    now: DateTime<Utc>,
    pools: &[(Uuid, String)],
) -> NoticeFacts {
    NoticeFacts {
        connection_id: connection.id,
        project_id: connection.project_id,
        connection_name: if connection.name.is_empty() {
            "XCP-ng connection".to_string()
        } else {
            connection.name.clone()
        },
        project_name: if connection.project_name.is_empty() {
            "Project".to_string()
        } else {
            connection.project_name.clone()
        },
        expires_at,
        step,
        now,
        pool_names: pools
            .iter()
            .map(|(_, name)| name.clone())
            .filter(|name| !name.is_empty())
            .collect(),
        edit_connection_link: edit_connection_link(
            &deps.public_base_url(),
            connection.project_id,
            connection.id,
        ),
    }
}

/// `warnOne`: a connection whose next step may be due, told of when it is - its people
/// written down first, then the step taken, then the pools' feeds and each person told.
/// Whether this run told it.
async fn warn_one(
    deps: &ExecutorDeps,
    connection: &TokenConnection,
    project_owners: &mut HashMap<Uuid, Vec<Uuid>>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let pool = &deps.pool;
    let Some(expires_at) = connection.expires_at else {
        return Ok(false);
    };
    let Some(step) = due_token_expiry_stage(expires_at, connection.warned_at, now) else {
        return Ok(false);
    };
    let pools = pools_read_by_connection(pool, connection.project_id, connection.id).await?;
    let pool_ids: Vec<Uuid> = pools.iter().map(|(id, _)| *id).collect();
    // A failure to read them tells nobody, and says so (`planForOwnersOf`).
    let (owners, is_project_owners) =
        match owners_of_pools(pool, connection.project_id, &pool_ids).await {
            Ok(owners) if !owners.is_empty() => (owners, false),
            Ok(_) => match project_owners.get(&connection.project_id) {
                Some(owners) => (owners.clone(), true),
                None => match resolve_project_owner_user_ids(pool, connection.project_id).await {
                    Ok(owners) => {
                        project_owners.insert(connection.project_id, owners.clone());
                        (owners, true)
                    }
                    Err(err) => {
                        tracing::error!(
                            connection_id = %connection.id,
                            error = %err,
                            "Could not read whom {NOTICE_KIND} {} is to tell. Telling nobody.",
                            connection.id
                        );
                        (Vec::new(), false)
                    }
                },
            },
            Err(err) => {
                tracing::error!(
                    connection_id = %connection.id,
                    error = %err,
                    "Could not read whom {NOTICE_KIND} {} is to tell. Telling nobody.",
                    connection.id
                );
                (Vec::new(), false)
            }
        };
    let delivery = plan(
        pool,
        connection.project_id,
        connection.id,
        notice_occurrence(expires_at, step),
        &owners,
        is_project_owners,
        now,
    )
    .await;

    // Taken: this run tells it, the token is the one read, and it is not told twice. The
    // connection's own time of change stands, as Node's write without hooks left it.
    let taken = sqlx::query(
        r#"UPDATE "XcpNgConnection"
           SET "apiTokenExpiryWarnedAt" = $2
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "isApiTokenSet" = TRUE
             AND "apiTokenExpiresAt" = $3
             AND "apiTokenExpiryWarnedAt" IS NOT DISTINCT FROM $4"#,
    )
    .bind(connection.id)
    .bind(now)
    .bind(expires_at)
    .bind(connection.warned_at)
    .execute(pool)
    .await?;
    if taken.rows_affected() == 0 {
        return Ok(false);
    }

    let name = connection.name.clone();
    write_feed_lines(deps, connection.project_id, &name, expires_at, now, &pools).await;
    let facts = facts_of(deps, connection, expires_at, step, now, &pools);
    tell(deps, &delivery, &facts).await;
    Ok(true)
}

/// A notice a stopped run left to be told (`findLeftPartWay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftPartWay {
    /// The connection's project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// The token's expiry and the step.
    pub occurrence: i32,
}

/// `findLeftPartWay`: the notices with people still `Pending` since a run that stopped.
pub async fn find_left_part_way(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<LeftPartWay>, sqlx::Error> {
    let attempted_before = now - ChronoDuration::minutes(RESUME_AFTER_MINUTES);
    let rows = sqlx::query(
        r#"SELECT "projectId", "eventId", "occurrence" FROM "OwnerNotificationDelivery"
           WHERE "status" = 'Pending' AND "kind" = $1 AND "attemptedAt" <= $2
           GROUP BY "kind", "projectId", "resourceId", "eventId", "occurrence"
           ORDER BY MIN("attemptedAt") ASC
           LIMIT $3"#,
    )
    .bind(NOTICE_KIND)
    .bind(attempted_before)
    .bind(TAKEN_UP_PER_RUN_AT_MOST)
    .fetch_all(pool)
    .await?;
    let mut left = Vec::with_capacity(rows.len());
    for row in rows {
        left.push(LeftPartWay {
            project_id: row.try_get("projectId")?,
            connection_id: row.try_get("eventId")?,
            occurrence: row.try_get("occurrence")?,
        });
    }
    Ok(left)
}

/// `takeUpLeftPartWay`: this run takes the notice's `Pending` people up, counting another
/// attempt of each; those three runs set out to tell are given up on, and so are those whose
/// user is gone. Returns the delivery of the rest.
pub async fn take_up(
    pool: &PgPool,
    left: &LeftPartWay,
    now: DateTime<Utc>,
) -> Result<Delivery, sqlx::Error> {
    let attempted_before = now - ChronoDuration::minutes(RESUME_AFTER_MINUTES);
    let rows = sqlx::query(
        r#"WITH "written" AS (
               UPDATE "OwnerNotificationDelivery"
               SET "attempts" = "attempts" + 1, "attemptedAt" = $5, "updatedAt" = NOW()
               WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3
                 AND "status" = 'Pending' AND "attemptedAt" <= $4
               RETURNING "_id", "userId", "attempts", "isProjectOwner", "createdAt"
           )
           SELECT "_id", "userId", "attempts", "isProjectOwner" FROM "written"
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(NOTICE_KIND)
    .bind(left.connection_id)
    .bind(left.occurrence)
    .bind(attempted_before)
    .bind(now)
    .fetch_all(pool)
    .await?;
    let mut exhausted = Vec::new();
    let mut to_tell = Vec::new();
    let mut is_project_owners = true;
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let user: Uuid = row.try_get("userId")?;
        let attempts: i32 = row.try_get("attempts")?;
        if attempts > ATTEMPTS_AT_MOST {
            exhausted.push(id);
        } else {
            is_project_owners &= row
                .try_get::<Option<bool>, _>("isProjectOwner")?
                .unwrap_or(false);
            to_tell.push((Some(id), user));
        }
    }
    if !exhausted.is_empty() {
        give_up_telling(pool, &exhausted, now).await?;
        tracing::error!(
            connection_id = %left.connection_id,
            owners = exhausted.len(),
            "Gave up telling owners of {NOTICE_KIND}: each of the {ATTEMPTS_AT_MOST} runs that set out to tell them stopped before it did."
        );
    }
    if !to_tell.is_empty() {
        let user_ids: Vec<Uuid> = to_tell.iter().map(|(_, user)| *user).collect();
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "User" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&user_ids)
        .fetch_all(pool)
        .await?;
        let gone: Vec<Uuid> = to_tell
            .iter()
            .filter(|(_, user)| !found.contains(user))
            .filter_map(|(row, _)| *row)
            .collect();
        if !gone.is_empty() {
            tracing::warn!(
                connection_id = %left.connection_id,
                owners = gone.len(),
                "Not telling owner(s) of {NOTICE_KIND}: their user is gone."
            );
            give_up_telling(pool, &gone, now).await?;
            to_tell.retain(|(_, user)| found.contains(user));
        }
    }
    Ok(Delivery {
        project_id: left.project_id,
        connection_id: left.connection_id,
        occurrence: left.occurrence,
        is_project_owners: is_project_owners && !to_tell.is_empty(),
        to_tell,
    })
}

/// `giveUp`: the delivery's people are not told - the token was replaced, renewed, removed or
/// let expire, or the connection is gone.
async fn give_up(
    pool: &PgPool,
    delivery: &Delivery,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let rows: Vec<Uuid> = delivery
        .to_tell
        .iter()
        .filter_map(|(row, _)| *row)
        .collect();
    if !rows.is_empty() {
        tracing::warn!(
            connection_id = %delivery.connection_id,
            owners = rows.len(),
            "Not telling owner(s) of {NOTICE_KIND}: {reason}."
        );
    }
    give_up_telling(pool, &rows, now).await
}

/// `resume`: the people a stopped run left untold, told first, exactly them - their
/// connection read again, and its step told with what it says now. One whose token was
/// replaced, renewed, removed or let expire since is given up. Never fails.
async fn resume(deps: &ExecutorDeps, now: DateTime<Utc>) {
    let pool = &deps.pool;
    let left = match find_left_part_way(pool, now).await {
        Ok(left) => left,
        Err(err) => {
            tracing::error!(
                error = %err,
                "Could not read the owners a stopped run of {NOTICE_KIND} left to be told"
            );
            return;
        }
    };
    for notice in left {
        let outcome: Result<(), sqlx::Error> = async {
            let delivery = take_up(pool, &notice, now).await?;
            if delivery.to_tell.is_empty() {
                return Ok(());
            }
            let connection = connection_by_id(pool, notice.connection_id).await?;
            let Some(connection) = connection.filter(|connection| {
                connection.is_api_token_set
                    && is_same_expiry(connection.expires_at, notice.occurrence)
            }) else {
                return give_up(
                    pool,
                    &delivery,
                    "the connection is gone, or its API token was replaced, renewed or removed",
                    now,
                )
                .await;
            };
            let Some(expires_at) = connection.expires_at.filter(|at| *at > now) else {
                return give_up(pool, &delivery, "the API token has expired", now).await;
            };
            let pools =
                pools_read_by_connection(pool, connection.project_id, connection.id).await?;
            let (_, step) = read_notice_occurrence(notice.occurrence);
            let facts = facts_of(deps, &connection, expires_at, step, now, &pools);
            tell(deps, &delivery, &facts).await;
            Ok(())
        }
        .await;
        if let Err(err) = outcome {
            tracing::error!(
                connection_id = %notice.connection_id,
                error = %err,
                "Telling the owners a stopped run left to be told of {NOTICE_KIND} failed. A later run tries again."
            );
        }
    }
}

/// `warnExpiringTokens`: one run at `now` - what a stopped run left untold first, then every
/// token whose next step is due, each told once. Returns how many connections it told of.
pub async fn run_warn_expiring_xcp_ng_tokens(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    resume(deps, now).await;
    let mut project_owners: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut told = 0u64;
    for connection in expiring_soon(&deps.pool, now).await? {
        match warn_one(deps, &connection, &mut project_owners, now).await {
            Ok(true) => told += 1,
            Ok(false) => {}
            // One connection that fails costs only itself: it is read again next hour.
            Err(err) => tracing::error!(
                project_id = %connection.project_id,
                connection_id = %connection.id,
                error = %err,
                "Could not warn about the API token of XCP-ng connection {}",
                connection.id
            ),
        }
    }
    Ok(told)
}

#[derive(Debug)]
struct XcpNgTokenExpiryExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for XcpNgTokenExpiryExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let warned = run_warn_expiring_xcp_ng_tokens(&self.deps, Utc::now())
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: warned,
            summary: format!("Sent XCP-ng API token expiry warning for {warned} connection(s)."),
        })
    }
}

/// Registers the `XcpNg:WarnExpiringApiTokens` executor override onto `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        XCP_NG_WARN_EXPIRING_TOKENS_JOB,
        Arc::new(XcpNgTokenExpiryExecutor { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::Value;

    /// The value of an email variable.
    fn var<'a>(request: &'a SendUserNotificationRequest, key: &str) -> Option<&'a Value> {
        request.email_envelope.vars.get(key)
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_token_is_told_of_two_weeks_before_and_on_its_last_day_each_once() {
        let now = at("2026-12-01T12:00:00Z");
        // 20 days out: nothing yet; expired: nothing.
        assert_eq!(
            due_token_expiry_stage(now + ChronoDuration::days(20), None, now),
            None
        );
        assert_eq!(
            due_token_expiry_stage(now - ChronoDuration::minutes(1), None, now),
            None
        );
        // 10 days out, never told: the two weeks.
        let in_10_days = now + ChronoDuration::days(10);
        assert_eq!(
            due_token_expiry_stage(in_10_days, None, now),
            Some(TokenExpiryStage::TwoWeeks)
        );
        // Told two days ago: not again.
        assert_eq!(
            due_token_expiry_stage(in_10_days, Some(now - ChronoDuration::days(2)), now),
            None
        );
        // 12 hours out, told ten days ago: its last day.
        let in_12_hours = now + ChronoDuration::hours(12);
        assert_eq!(
            due_token_expiry_stage(in_12_hours, Some(now - ChronoDuration::days(10)), now),
            Some(TokenExpiryStage::LastDay)
        );
        // Told inside its last day: not again.
        assert_eq!(
            due_token_expiry_stage(in_12_hours, Some(now - ChronoDuration::hours(2)), now),
            None
        );
        // Exactly 14 days and exactly a day are inside their steps.
        assert_eq!(
            due_step(now + ChronoDuration::days(14), now),
            Some(TokenExpiryStage::TwoWeeks)
        );
        assert_eq!(
            due_step(now + ChronoDuration::days(1), now),
            Some(TokenExpiryStage::LastDay)
        );
    }

    #[test]
    fn a_step_of_a_token_is_one_occurrence() {
        // 29,916,000 minutes and the last day are 299160002.
        let expires_at = Utc
            .timestamp_millis_opt(29_916_000 * 60_000 + 30_000)
            .single()
            .unwrap_or_default();
        let occurrence = notice_occurrence(expires_at, TokenExpiryStage::LastDay);
        assert_eq!(occurrence, 299_160_002);
        assert_eq!(
            read_notice_occurrence(occurrence),
            (29_916_000, TokenExpiryStage::LastDay)
        );
        assert_eq!(
            read_notice_occurrence(299_160_001).1,
            TokenExpiryStage::TwoWeeks
        );
        assert!(is_same_expiry(Some(expires_at), occurrence));
        assert!(!is_same_expiry(
            Some(expires_at + ChronoDuration::minutes(1)),
            occurrence
        ));
        assert!(!is_same_expiry(None, occurrence));
    }

    #[test]
    fn the_feed_line_says_when_and_what_stops() {
        let now = at("2026-12-01T12:00:00Z");
        let (line, more) = feed_line("Paris XO", at("2026-12-11T09:00:00Z"), now);
        assert_eq!(
            line,
            "⏳ The Xen Orchestra API token of `Paris XO` expires on 2026-12-11, in 10 days. Metrics keep coming without it; alarms and backups need it."
        );
        assert_eq!(
            more,
            "Create a new token for the read-only user in Xen Orchestra - in its user settings, or with `xo-cli create-token` - and paste it into API Token with Edit Connection on the connection's page in OneUptime (XCP-ng, then Connections)."
        );
        let (line, _) = feed_line("Paris XO", at("2026-12-02T09:00:00Z"), now);
        assert_eq!(
            line,
            "⏳ The Xen Orchestra API token of `Paris XO` expires within a day, on 2026-12-02. Metrics keep coming without it; alarms and backups need it."
        );
    }

    fn facts(step: TokenExpiryStage, pools: usize) -> NoticeFacts {
        NoticeFacts {
            connection_id: Uuid::nil(),
            project_id: Uuid::nil(),
            connection_name: "Paris {XO}".to_string(),
            project_name: "Acme".to_string(),
            expires_at: at("2026-12-15T08:00:00Z"),
            step,
            now: at("2026-12-01T12:00:00Z"),
            pool_names: (1..=pools).map(|n| format!("Pool {n}")).collect(),
            edit_connection_link: edit_connection_link(
                "https://oneuptime.example/",
                Uuid::nil(),
                Uuid::nil(),
            ),
        }
    }

    #[test]
    fn a_notice_reads_as_node_writes_it() {
        let recipient = NoticeRecipient {
            timezone: Some("Europe/Paris".to_string()),
            clock_format: Some("24-hour".to_string()),
            is_owner: true,
        };
        let request = notice_request(
            &facts(TokenExpiryStage::TwoWeeks, 12),
            &recipient,
            Uuid::nil(),
        );
        assert_eq!(request.event_type, NOTICE_EVENT_TYPE);
        assert_eq!(
            request.email_envelope.subject,
            "[XCP-ng] The Xen Orchestra API token of Paris XO expires in 14 days"
        );
        assert_eq!(
            request.email_envelope.template_type.as_deref(),
            Some(NOTICE_EMAIL_TEMPLATE)
        );
        let link = "https://oneuptime.example/dashboard/00000000-0000-0000-0000-000000000000/xcp-ng/connections/00000000-0000-0000-0000-000000000000?edit=connection";
        assert_eq!(
            request.sms_message,
            format!("OneUptime: XCP-ng connection Paris {{XO}}: its Xen Orchestra API token expires in 14 days, on Dec 15, 2026, 09:00 CET. Metrics keep coming without it; alarms, backups and missing patches stop. Enter a new token with Edit Connection: {link} Turn off in User Settings > Notification Settings.")
        );
        assert_eq!(
            request.push_title,
            "The Xen Orchestra API token of Paris {XO} expires in 14 days"
        );
        assert_eq!(
            request.push_body,
            "XCP-ng connection Paris {XO}: its Xen Orchestra API token expires in 14 days, on Dec 15, 2026, 09:00 CET. Tap to enter a new token."
        );
        assert_eq!(request.push_url.as_deref(), Some(link));
        assert!(request
            .call_message
            .starts_with("This is a message from OneUptime. XCP-ng connection Paris {XO}"));
        assert_eq!(var(&request, "hasPools"), Some(&json!("true")));
        assert_eq!(
            var(&request, "poolNames")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(MOST_POOLS_NAMED)
        );
        assert_eq!(
            var(&request, "morePoolsLabel"),
            Some(&json!("and 2 more pools"))
        );
        assert_eq!(var(&request, "isOwner"), Some(&json!("true")));
        assert_eq!(var(&request, "isLastDay"), None);
        assert_eq!(
            var(&request, "expiresAt"),
            Some(&json!("Dec 15, 2026, 09:00 CET"))
        );
        assert!(request.whatsapp.is_none());
    }

    #[test]
    fn a_last_day_notice_to_a_project_owner_says_so() {
        let recipient = NoticeRecipient::default();
        let mut last_day = facts(TokenExpiryStage::LastDay, 1);
        last_day.now = at("2026-12-14T20:00:00Z");
        let request = notice_request(&last_day, &recipient, Uuid::nil());
        assert_eq!(
            request.email_envelope.subject,
            "[XCP-ng] The Xen Orchestra API token of Paris XO expires within a day"
        );
        assert_eq!(var(&request, "isLastDay"), Some(&json!("true")));
        assert_eq!(var(&request, "isOwner"), None);
        assert_eq!(var(&request, "morePoolsLabel"), Some(&json!("")));
        // No zone set: the text in UTC on the 12-hour clock, the email in the six zones.
        assert!(request
            .push_body
            .contains("expires within a day, on Dec 15, 2026, 8:00 AM UTC."));
        let expires = var(&request, "expiresAt")
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert_eq!(expires.split("<br/>").count(), 6);
        let none = notice_request(
            &facts(TokenExpiryStage::TwoWeeks, 0),
            &recipient,
            Uuid::nil(),
        );
        assert_eq!(var(&none, "hasPools"), Some(&json!("")));
        assert_eq!(var(&none, "morePoolsLabel"), Some(&json!("")));
    }

    #[test]
    fn how_far_off_it_is_never_reads_as_less_than_a_day() {
        let mut close = facts(TokenExpiryStage::TwoWeeks, 0);
        close.expires_at = close.now + ChronoDuration::hours(30);
        assert_eq!(when_label(&close), "in 2 days");
        close.expires_at = close.now + ChronoDuration::hours(20);
        assert_eq!(when_label(&close), "in 1 day");
        assert_eq!(days_until(close.now, close.now), 0);
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn coverage_push_xcp_ng_token_expiry_warn_and_resume_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let conn_due = Uuid::new_v4();
        let conn_resume_ok = Uuid::new_v4();
        let conn_resume_gone = Uuid::new_v4();
        let conn_resume_expired = Uuid::new_v4();
        let pool_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();
        let now = Utc::now();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'XcpCo', $2, 1)"#)
            .bind(pid).bind(format!("xcp-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "timezone", "clockFormat", "version") VALUES ($1, 'xo@acme.test', 'XO', $2, 'UTC', '24h', 1)"#)
            .bind(uid).bind(format!("xou-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Owners', $3, 1)"#)
            .bind(team_id).bind(pid).bind(format!("xot-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "version") VALUES ($1, $2, $3, 'ProjectOwner', 1)"#)
            .bind(Uuid::new_v4()).bind(pid).bind(team_id).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version") VALUES ($1, $2, $3, $4, TRUE, 1)"#)
            .bind(Uuid::new_v4()).bind(pid).bind(team_id).bind(uid).execute(&pool).await?;

        // Connection due for LastDay warning + pool linked to it
        let exp_due = now + ChronoDuration::hours(12);
        sqlx::query(
            r#"INSERT INTO "XcpNgConnection"
               ("_id", "projectId", "name", "address", "connectionType", "isApiTokenSet", "apiTokenExpiresAt", "version")
               VALUES ($1, $2, 'Paris XO', 'https://xo.acme.test', 'XenOrchestra', TRUE, $3, 1)"#,
        )
        .bind(conn_due).bind(pid).bind(exp_due).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "XcpNgPool" ("_id", "projectId", "name", "slug", "poolIdentifier", "xcpNgConnectionId", "version")
               VALUES ($1, $2, 'Pool 1', $3, 'p-1', $4, 1)"#,
        )
        .bind(pool_id).bind(pid).bind(format!("xp-{sfx}")).bind(conn_due).execute(&pool).await?;

        // Connection with pending delivery to resume (same expiry, still future)
        let exp_resume = now + ChronoDuration::days(5);
        sqlx::query(
            r#"INSERT INTO "XcpNgConnection"
               ("_id", "projectId", "name", "address", "connectionType", "isApiTokenSet", "apiTokenExpiresAt", "apiTokenExpiryWarnedAt", "version")
               VALUES ($1, $2, 'Resume XO', 'https://xo2.acme.test', 'XenOrchestra', TRUE, $3, $4, 1)"#,
        )
        .bind(conn_resume_ok).bind(pid).bind(exp_resume).bind(now - ChronoDuration::hours(1)).execute(&pool).await?;

        // Connection with expired token -> resume calls give_up ("expired")
        let exp_past = now - ChronoDuration::hours(2);
        sqlx::query(
            r#"INSERT INTO "XcpNgConnection"
               ("_id", "projectId", "name", "address", "connectionType", "isApiTokenSet", "apiTokenExpiresAt", "version")
               VALUES ($1, $2, 'Expired XO', 'https://xo3.acme.test', 'XenOrchestra', TRUE, $3, 1)"#,
        )
        .bind(conn_resume_expired).bind(pid).bind(exp_past).execute(&pool).await?;

        let old_attempt = now - ChronoDuration::minutes(RESUME_AFTER_MINUTES + 5);
        let ghost_user = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "deletedAt", "version") VALUES ($1, 'ghost@acme.test', 'Ghost', $2, NOW(), 1)"#)
            .bind(ghost_user).bind(format!("xog-{sfx}")).execute(&pool).await?;
        let occ_ok = notice_occurrence(exp_resume, TokenExpiryStage::TwoWeeks);
        let occ_exp = notice_occurrence(exp_past, TokenExpiryStage::LastDay);
        let occ_gone = notice_occurrence(exp_resume, TokenExpiryStage::LastDay);
        // Seed Pending rows: active user + exhausted attempts + nonexistent ghost user + gone connection + expired connection
        for (cid, occ, u, attempts) in [
            (conn_resume_ok, occ_ok, uid, 1i32),
            (conn_resume_ok, occ_ok, ghost_user, 1i32),
            (conn_resume_gone, occ_gone, uid, 1i32),
            (conn_resume_expired, occ_exp, uid, 1i32),
            (conn_resume_expired, occ_exp, ghost_user, ATTEMPTS_AT_MOST),
        ] {
            sqlx::query(
                r#"INSERT INTO "OwnerNotificationDelivery"
                   ("projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
                    "isProjectOwner", "status", "attempts", "attemptedAt", "version")
                   VALUES ($1, $2, $3, $3, $4, $5, TRUE, 'Pending', $6, $7, 1)"#,
            )
            .bind(pid)
            .bind(NOTICE_KIND)
            .bind(cid)
            .bind(occ)
            .bind(u)
            .bind(attempts)
            .bind(old_attempt)
            .execute(&pool)
            .await?;
        }

        // Also test plan() with empty owners + duplicate owners
        assert!(plan(&pool, pid, conn_due, 1, &[], true, now)
            .await
            .to_tell
            .is_empty());
        let planned = plan(&pool, pid, conn_due, 999, &[uid, uid], true, now).await;
        assert_eq!(planned.to_tell.len(), 1);

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::new(service),
            Arc::new(LocalCacheBackend::new(64)),
        );
        // Run full job: resumes pending deliveries (ok, gone, expired, exhausted, ghost) AND warns conn_due!
        let told = run_warn_expiring_xcp_ng_tokens(&deps, now).await?;
        assert_eq!(told, 1);
        // Second run skips already-warned connection
        assert_eq!(run_warn_expiring_xcp_ng_tokens(&deps, now).await?, 0);

        // Closed pool covers plan/tell error logging paths + empty give_up_telling
        give_up_telling(&pool, &[], now).await?;
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let fallback = plan(&closed, pid, conn_due, 777, &[uid], true, now).await;
        assert_eq!(fallback.to_tell, vec![(None, uid)]);
        let closed_deps =
            ExecutorDeps::new(closed, Arc::clone(&deps.service), Arc::clone(&deps.cache));
        let dummy_facts = NoticeFacts {
            project_id: pid,
            project_name: "XO".into(),
            connection_id: conn_due,
            connection_name: "XO 1".into(),
            expires_at: now + ChronoDuration::days(1),
            step: TokenExpiryStage::LastDay,
            now,
            pool_names: vec!["Pool 1".into()],
            edit_connection_link: "https://oneuptime.test/setup".into(),
        };
        assert_eq!(tell(&closed_deps, &planned, &dummy_facts).await, 0);
        assert_eq!(tell(&closed_deps, &fallback, &dummy_facts).await, 0);

        Ok(())
    }
}
