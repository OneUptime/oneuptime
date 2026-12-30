//! Incident and alert episode owner notification event wording.

use super::incidents_and_alerts::*;
use super::*;
use crate::executors::owner_added::{number, number_label, put, put_colors, text};
use crate::executors::owner_events::{Listed, Naming, Notice, Sentence};
use crate::executors::support::ExecutorDeps;
use crate::owner_dispatch::OwnerNotificationKind;
use crate::owner_words::{call, uppercase_first, OwnerPush, RecordNoun};
use crate::user_notifications::{
    NotificationAbout, EVENT_ALERT_ADDED_TO_EPISODE, EVENT_ALERT_EPISODE_CREATED,
    EVENT_ALERT_EPISODE_NOTE_POSTED, EVENT_ALERT_EPISODE_STATE_CHANGED,
    EVENT_INCIDENT_ADDED_TO_EPISODE, EVENT_INCIDENT_EPISODE_CREATED,
    EVENT_INCIDENT_EPISODE_NOTE_POSTED, EVENT_INCIDENT_EPISODE_STATE_CHANGED,
};
use chrono::{DateTime, Utc};
use ou_model_hooks::alert_episode_feed::ALERT_EPISODE_FEED;
use ou_model_hooks::feed::{FeedTable, BLUE_500, YELLOW_500};
use ou_model_hooks::incident_episode_feed::INCIDENT_EPISODE_FEED;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

// ============================================================================
// Episodes
// ============================================================================

/// Which kind of episode: of incidents, or of alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Incident,
    Alert,
}

impl Side {
    pub(super) fn episode_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentEpisode",
            Self::Alert => "AlertEpisode",
        }
    }

    pub(super) fn state_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentState",
            Self::Alert => "AlertState",
        }
    }

    pub(super) fn timeline(self) -> Timeline {
        match self {
            Self::Incident => Timeline {
                table: "IncidentEpisodeStateTimeline",
                record_column: "incidentEpisodeId",
                state_table: "IncidentState",
                state_column: "incidentStateId",
            },
            Self::Alert => Timeline {
                table: "AlertEpisodeStateTimeline",
                record_column: "alertEpisodeId",
                state_table: "AlertState",
                state_column: "alertStateId",
            },
        }
    }

    /// "Incident Episode".
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Incident => "Incident Episode",
            Self::Alert => "Alert Episode",
        }
    }

    /// "incident episode".
    pub(super) fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident episode",
            Self::Alert => "alert episode",
        }
    }

    /// "incident": what the episode groups.
    pub(super) fn member(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    pub(super) fn path(self) -> &'static str {
        match self {
            Self::Incident => "incidents/episodes",
            Self::Alert => "alerts/episodes",
        }
    }

    pub(super) fn record_noun(self) -> RecordNoun {
        match self {
            Self::Incident => RecordNoun::IncidentEpisode,
            Self::Alert => RecordNoun::AlertEpisode,
        }
    }

    pub(super) fn feed(self) -> FeedTable {
        match self {
            Self::Incident => INCIDENT_EPISODE_FEED,
            Self::Alert => ALERT_EPISODE_FEED,
        }
    }

    pub(super) fn about(self, episode_id: Uuid) -> NotificationAbout {
        match self {
            Self::Incident => NotificationAbout {
                incident_episode_id: Some(episode_id),
                ..NotificationAbout::default()
            },
            Self::Alert => NotificationAbout {
                alert_episode_id: Some(episode_id),
                ..NotificationAbout::default()
            },
        }
    }
}

/// An episode, as its notifications read it.
pub(super) struct Episode {
    pub(super) id: Uuid,
    pub(super) title: String,
    pub(super) description: Option<String>,
    pub(super) number: Option<i32>,
    pub(super) with_prefix: Option<String>,
    pub(super) created_at: Option<DateTime<Utc>>,
    pub(super) created_by_user: Option<Uuid>,
    pub(super) project_name: String,
    pub(super) state_name: Option<String>,
    pub(super) state_color: Option<String>,
    pub(super) severity_name: Option<String>,
    pub(super) severity_color: Option<String>,
}

impl Episode {
    pub(super) fn number_str(&self) -> String {
        number_label(self.with_prefix.as_deref(), self.number)
    }

    pub(super) fn identifier(&self) -> String {
        numbered_identifier(&self.number_str(), self.number, &self.title)
    }

    /// `episodeNumberWithPrefix || "#" + episodeNumber`.
    pub(super) fn display_number(&self) -> String {
        self.with_prefix
            .clone()
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| format!("#{}", raw_number(self.number)))
    }
}

pub(super) async fn read_episode(
    pool: &PgPool,
    side: Side,
    project_id: Uuid,
    episode_id: Uuid,
) -> Result<Option<Episode>, sqlx::Error> {
    let (state_column, severity_table, severity_column) = match side {
        Side::Incident => (
            "currentIncidentStateId",
            "IncidentSeverity",
            "incidentSeverityId",
        ),
        Side::Alert => ("currentAlertStateId", "AlertSeverity", "alertSeverityId"),
    };
    let row = read_one(
        pool,
        &format!(
            r#"SELECT e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                      e."createdAt", e."createdByUserId", p."name" AS "projectName",
                      st."name" AS "stateName", st."color" AS "stateColor",
                      sev."name" AS "sevName", sev."color" AS "sevColor"
               FROM "{table}" e
               LEFT JOIN "Project" p ON p."_id" = e."projectId"
               LEFT JOIN "{state_table}" st ON st."_id" = e."{state_column}" AND st."deletedAt" IS NULL
               LEFT JOIN "{severity_table}" sev ON sev."_id" = e."{severity_column}" AND sev."deletedAt" IS NULL
               WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL"#,
            table = side.episode_table(),
            state_table = side.state_table(),
        ),
        &[episode_id, project_id],
    )
    .await?;
    Ok(row.map(|row| Episode {
        id: episode_id,
        title: text(&row, "title").unwrap_or_default(),
        description: text(&row, "description"),
        number: number(&row, "episodeNumber"),
        with_prefix: text(&row, "episodeNumberWithPrefix"),
        created_at: moment(&row, "createdAt"),
        created_by_user: uuid(&row, "createdByUserId"),
        project_name: text(&row, "projectName").unwrap_or_default(),
        state_name: text(&row, "stateName"),
        state_color: text(&row, "stateColor"),
        severity_name: text(&row, "sevName"),
        severity_color: text(&row, "sevColor"),
    }))
}

/// The variables every episode email starts with.
pub(super) fn episode_vars(
    episode: &Episode,
    link: &str,
    state_name: &str,
    state_color: Option<&str>,
) -> Map<String, Value> {
    let mut vars = Map::new();
    put(&mut vars, "episodeTitle", episode.title.as_str());
    put(&mut vars, "episodeNumber", episode.number_str());
    put(&mut vars, "projectName", episode.project_name.as_str());
    put(&mut vars, "currentState", state_name);
    put_colors(&mut vars, "currentState", state_color);
    put(
        &mut vars,
        "episodeSeverity",
        or(episode.severity_name.clone(), "Not Set"),
    );
    put_colors(
        &mut vars,
        "episodeSeverity",
        episode.severity_color.as_deref(),
    );
    put(&mut vars, "episodeViewLink", link);
    vars
}

/// `IncidentEpisodeOwners/` and `AlertEpisodeOwners/SendCreatedResourceNotification`.
pub(super) async fn episode_created(
    deps: &ExecutorDeps,
    notice: &Notice,
    side: Side,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some(episode) = read_episode(pool, side, notice.project_id, notice.resource_id).await?
    else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, side.path(), episode.id);
    let number_str = episode.number_str();
    let mut vars = episode_vars(
        &episode,
        &link,
        episode.state_name.as_deref().unwrap_or_default(),
        episode.state_color.as_deref(),
    );
    put(
        &mut vars,
        "episodeDescription",
        html(episode.description.as_deref()),
    );
    put(
        &mut vars,
        "declaredBy",
        declared_by(pool, episode.created_by_user, None).await,
    );
    let identifier = episode.identifier();
    let (event_type, template, whatsapp_id) = match side {
        Side::Incident => (
            EVENT_INCIDENT_EPISODE_CREATED,
            "IncidentEpisodeOwnerResourceCreated.hbs",
            WhatsAppTemplateId::IncidentEpisodeCreatedOwnerNotification,
        ),
        Side::Alert => (
            EVENT_ALERT_EPISODE_CREATED,
            "AlertEpisodeOwnerResourceCreated.hbs",
            WhatsAppTemplateId::AlertEpisodeCreatedOwnerNotification,
        ),
    };
    let told = Told {
        event_type,
        subject: format!("[New {} {number_str}] - {}", side.title(), episode.title),
        template,
        sms_sentence: format!("New {} created: {identifier}.", side.noun()),
        call: call(&format!("New {} created: {identifier}.", side.noun())),
        push: OwnerPush::generic(
            format!("{} {number_str} Created: {}", side.title(), episode.title),
            format!(
                "A new {} {number_str} has been created in {}. Click to view details.",
                side.noun(),
                episode.project_name
            ),
            Some(&link),
        )
        .with_tag(match side {
            Side::Incident => "incident-episode-created",
            Side::Alert => "alert-episode-created",
        })
        .with_require_interaction(true),
        whatsapp: whatsapp(
            whatsapp_id,
            &[
                ("episode_title", episode.title.clone()),
                ("project_name", episode.project_name.clone()),
                ("episode_link", link.clone()),
                ("episode_number", episode.display_number()),
            ],
        ),
        about: side.about(episode.id),
    };
    let created_at = episode.created_at.unwrap_or_else(Utc::now);
    Ok(Prepared::same(
        words(told, vars, vec![("declaredAt", created_at)]),
        Some(feed(
            side.feed(),
            YELLOW_500,
            Sentence::Created(side.record_noun()),
            Naming::Person,
        )),
    ))
}

/// `IncidentEpisodeOwners/` and `AlertEpisodeOwners/SendStateChangeNotification`.
pub(super) async fn episode_state_changed(
    deps: &ExecutorDeps,
    notice: &Notice,
    side: Side,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let timeline = side.timeline();
    let Some(change) = read_state_change(pool, notice, timeline, true).await? else {
        return Ok(None);
    };
    let Some(episode) = read_episode(pool, side, notice.project_id, change.record_id).await? else {
        return Ok(None);
    };
    let previous = previous_state(
        pool,
        timeline,
        episode.id,
        change.starts_at,
        change.created_at,
    )
    .await;
    let link = link(deps, notice.project_id, side.path(), episode.id);
    let number_str = episode.number_str();
    let state = &change.state_name;
    let mut vars = episode_vars(&episode, &link, state, change.state_color.as_deref());
    put_previous(&mut vars, "previousState", previous.as_ref());
    put(
        &mut vars,
        "previousStateDurationText",
        previous
            .as_ref()
            .map(Previous::duration_text)
            .unwrap_or_default(),
    );
    put(
        &mut vars,
        "episodeDescription",
        html(episode.description.as_deref()),
    );
    let identifier = episode.identifier();
    let from = from_previous(previous.as_ref());
    let (event_type, template, whatsapp_id) = match side {
        Side::Incident => (
            EVENT_INCIDENT_EPISODE_STATE_CHANGED,
            "IncidentEpisodeOwnerStateChanged.hbs",
            WhatsAppTemplateId::IncidentEpisodeStateChangedOwnerNotification,
        ),
        Side::Alert => (
            EVENT_ALERT_EPISODE_STATE_CHANGED,
            "AlertEpisodeOwnerStateChanged.hbs",
            WhatsAppTemplateId::AlertEpisodeStateChangedOwnerNotification,
        ),
    };
    let told = Told {
        event_type,
        subject: format!(
            "[{} {} {number_str}] - {}",
            uppercase_first(state),
            side.title(),
            episode.title
        ),
        template,
        sms_sentence: format!(
            "{} {identifier} - state changed{from} to {state}.",
            side.title()
        ),
        call: call(&format!(
            "{} {identifier} state changed{from} to {state}.",
            side.title()
        )),
        push: OwnerPush::generic(
            format!(
                "{} {number_str} State Changed: {}",
                side.title(),
                episode.title
            ),
            format!(
                "{} {number_str} state changed{from} to {state} in {}. Click to view details.",
                uppercase_first(side.noun()),
                episode.project_name
            ),
            Some(&link),
        )
        .with_tag(match side {
            Side::Incident => "incident-episode-state-changed",
            Side::Alert => "alert-episode-state-changed",
        })
        .with_require_interaction(true),
        whatsapp: whatsapp(
            whatsapp_id,
            &[
                ("episode_title", episode.title.clone()),
                ("episode_state", state.clone()),
                ("episode_link", link.clone()),
                (
                    "episode_number",
                    prefixed_or_raw(episode.with_prefix.as_deref(), episode.number, ""),
                ),
            ],
        ),
        about: side.about(episode.id),
    };
    let changed_at = change.created_at.unwrap_or_else(Utc::now);
    Ok(Prepared::same(
        words(told, vars, vec![("stateChangedAt", changed_at)]),
        Some(feed(
            side.feed(),
            BLUE_500,
            Sentence::StateChanged(side.record_noun(), change.state_name.clone()),
            Naming::Linked,
        )),
    ))
}

/// `IncidentEpisodeOwners/` and `AlertEpisodeOwners/SendNotePostedNotification`: an alert
/// episode's notes are all private.
pub(super) async fn episode_note(
    deps: &ExecutorDeps,
    notice: &Notice,
    side: Side,
    is_private: bool,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let (table, record_column) = match (side, is_private) {
        (Side::Incident, false) => ("IncidentEpisodePublicNote", "incidentEpisodeId"),
        (Side::Incident, true) => ("IncidentEpisodeInternalNote", "incidentEpisodeId"),
        (Side::Alert, _) => ("AlertEpisodeInternalNote", "alertEpisodeId"),
    };
    let Some((episode_id, note)) =
        read_note(pool, notice, table, record_column, !is_private).await?
    else {
        return Ok(None);
    };
    let Some(episode) = read_episode(pool, side, notice.project_id, episode_id).await? else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, side.path(), episode.id);
    let number_str = episode.number_str();
    let mut vars = episode_vars(
        &episode,
        &link,
        episode.state_name.as_deref().unwrap_or_default(),
        episode.state_color.as_deref(),
    );
    put(&mut vars, "note", html(note.as_deref()));
    if is_private {
        put(&mut vars, "isPrivateNote", "true");
    }
    let identifier = episode.identifier();
    let (event_type, template, whatsapp_id) = match side {
        Side::Incident => (
            EVENT_INCIDENT_EPISODE_NOTE_POSTED,
            "IncidentEpisodeOwnerNotePosted.hbs",
            WhatsAppTemplateId::IncidentEpisodeNotePostedOwnerNotification,
        ),
        Side::Alert => (
            EVENT_ALERT_EPISODE_NOTE_POSTED,
            "AlertEpisodeOwnerNotePosted.hbs",
            WhatsAppTemplateId::AlertEpisodeNotePostedOwnerNotification,
        ),
    };
    let told = Told {
        event_type,
        subject: format!("[Update {} {number_str}] - {}", side.title(), episode.title),
        template,
        sms_sentence: format!("New note posted on {} {identifier}.", side.noun()),
        call: call(&format!(
            "New note posted on {} {identifier}. To see the note, go to OneUptime Dashboard.",
            side.noun()
        )),
        push: OwnerPush::generic(
            format!(
                "{} {number_str} Note Posted: {}",
                side.title(),
                episode.title
            ),
            format!(
                "A new note has been posted on {} {number_str} in {}. Click to view details.",
                side.noun(),
                episode.project_name
            ),
            Some(&link),
        )
        .with_tag(match side {
            Side::Incident => "incident-episode-note-posted",
            Side::Alert => "alert-episode-note-posted",
        })
        .with_require_interaction(true),
        whatsapp: whatsapp(
            whatsapp_id,
            &[
                ("episode_title", episode.title.clone()),
                ("episode_link", link.clone()),
                (
                    "episode_number",
                    prefixed_or_raw(episode.with_prefix.as_deref(), episode.number, ""),
                ),
            ],
        ),
        about: side.about(episode.id),
    };
    Ok(Prepared::same(
        words(told, vars, Vec::new()),
        Some(feed(
            side.feed(),
            BLUE_500,
            Sentence::NotePosted(side.record_noun(), is_private),
            Naming::Person,
        )),
    ))
}

/// One member of an episode's batch: the record added, and when.
#[derive(Debug, Clone)]
pub(crate) struct BatchMember {
    /// The member row.
    pub id: Uuid,
    /// The incident or alert added.
    pub record_id: Uuid,
    /// When it was added (`addedAt || createdAt`).
    pub added_at: Option<DateTime<Utc>>,
    /// When its row was made, which orders the batch.
    pub created_at: Option<DateTime<Utc>>,
}

/// The table of an episode's members, the column naming the episode, the one naming the
/// record added, and the column saying its owners were told.
pub(crate) fn member_columns(
    kind: OwnerNotificationKind,
) -> (&'static str, &'static str, &'static str, &'static str) {
    if kind == OwnerNotificationKind::AlertEpisodeAlertAdded {
        (
            "AlertEpisodeMember",
            "alertEpisodeId",
            "alertId",
            "isOwnerNotifiedOfAlertAdded",
        )
    } else {
        (
            "IncidentEpisodeMember",
            "incidentEpisodeId",
            "incidentId",
            "isOwnerNotifiedOfIncidentAdded",
        )
    }
}

/// Members in the order a batch keeps them (`inBatchOrder`): by when their row was made, then
/// by id.
pub(crate) fn in_batch_order(members: &mut [BatchMember]) {
    members.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.to_string().cmp(&b.id.to_string()))
    });
}

/// The batch a notification is of, read again (`readBatch`): `size` of the episode's told
/// members, from its first on.
pub(super) async fn read_batch(
    pool: &PgPool,
    notice: &Notice,
) -> Result<Vec<BatchMember>, sqlx::Error> {
    let (table, episode_column, record_column, told_column) = member_columns(notice.kind);
    let first: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "createdAt" FROM "{table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(notice.event_id)
    .fetch_optional(pool)
    .await?;
    let Some(Some(first_at)) = first else {
        return Ok(Vec::new());
    };
    let size = usize::try_from(notice.occurrence.max(0)).unwrap_or(0);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "{record_column}" AS "recordId", COALESCE("addedAt", "createdAt") AS "addedAt",
                  "createdAt"
           FROM "{table}"
           WHERE "{episode_column}" = $1 AND "{told_column}" = TRUE AND "createdAt" >= $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $3"#
    )))
    .bind(notice.resource_id)
    .bind(first_at)
    .bind(i64::try_from(size.saturating_mul(2).saturating_add(10)).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    let mut members: Vec<BatchMember> = rows
        .iter()
        .filter_map(|row| {
            Some(BatchMember {
                id: uuid(row, "_id")?,
                record_id: uuid(row, "recordId")?,
                added_at: moment(row, "addedAt"),
                created_at: moment(row, "createdAt"),
            })
        })
        .collect();
    in_batch_order(&mut members);
    let Some(from) = members
        .iter()
        .position(|member| member.id == notice.event_id)
    else {
        return Ok(Vec::new());
    };
    Ok(members.into_iter().skip(from).take(size).collect())
}

/// What a batch's notification says, read from its members (`notifyOwnersOfIncidentsAdded`,
/// `notifyOwnersOfAlertsAdded`); none when the episode or every record added is gone.
pub(crate) async fn prepare_batch(
    deps: &ExecutorDeps,
    notice: &Notice,
    members: &[BatchMember],
) -> Result<Option<Prepared>, sqlx::Error> {
    let side = if notice.kind == OwnerNotificationKind::AlertEpisodeAlertAdded {
        Side::Alert
    } else {
        Side::Incident
    };
    let pool = &deps.pool;
    if members.is_empty() {
        return Ok(None);
    }
    let Some(episode) = read_episode(pool, side, notice.project_id, notice.resource_id).await?
    else {
        return Ok(None);
    };
    let (record_table, number_column, prefix_column, severity_table, severity_column, path) =
        match side {
            Side::Incident => (
                "Incident",
                "incidentNumber",
                "incidentNumberWithPrefix",
                "IncidentSeverity",
                "incidentSeverityId",
                "incidents",
            ),
            Side::Alert => (
                "Alert",
                "alertNumber",
                "alertNumberWithPrefix",
                "AlertSeverity",
                "alertSeverityId",
                "alerts",
            ),
        };
    let ids: Vec<Uuid> = members.iter().map(|member| member.record_id).collect();
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT r."_id", r."title", COALESCE(r."isPrivate", FALSE) AS "isPrivate",
                  r."{number_column}" AS "number", r."{prefix_column}" AS "numberWithPrefix",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "{record_table}" r
           LEFT JOIN "{severity_table}" sev ON sev."_id" = r."{severity_column}" AND sev."deletedAt" IS NULL
           WHERE r."_id" = ANY($1) AND r."deletedAt" IS NULL"#
    )))
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let added_at: HashMap<Uuid, Option<DateTime<Utc>>> = members
        .iter()
        .map(|member| (member.record_id, member.added_at))
        .collect();
    // Oldest first, so the newest is at the bottom.
    let mut records: Vec<&PgRow> = rows.iter().collect();
    records.sort_by_key(|row| {
        uuid(row, "_id")
            .and_then(|id| added_at.get(&id).copied().flatten())
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    });
    let count = records.len();
    let member = side.member();
    let (title_key, number_key, severity_key, link_key, list_key) = match side {
        Side::Incident => (
            "incidentTitle",
            "incidentNumber",
            "incidentSeverity",
            "incidentViewLink",
            "incidents",
        ),
        Side::Alert => (
            "alertTitle",
            "alertNumber",
            "alertSeverity",
            "alertViewLink",
            "alerts",
        ),
    };
    let mut items = Vec::new();
    for row in records.iter().take(MEMBERS_IN_EMAIL_AT_MOST) {
        let Some(id) = uuid(row, "_id") else {
            continue;
        };
        let mut item = Map::new();
        put(
            &mut item,
            number_key,
            number_label(
                text(row, "numberWithPrefix").as_deref(),
                number(row, "number"),
            ),
        );
        put(&mut item, severity_key, or(text(row, "sevName"), "Not Set"));
        put_colors(&mut item, severity_key, text(row, "sevColor").as_deref());
        put(&mut item, link_key, link(deps, notice.project_id, path, id));
        // A private record's title never goes into the email, whoever reads it.
        if row.try_get::<bool, _>("isPrivate").unwrap_or(false) {
            put(&mut item, "isPrivate", "true");
        } else {
            put(&mut item, title_key, text(row, "title").unwrap_or_default());
        }
        let when = added_at
            .get(&id)
            .copied()
            .flatten()
            .unwrap_or_else(Utc::now);
        items.push((item, when));
    }
    let remaining = count.saturating_sub(MEMBERS_IN_EMAIL_AT_MOST);
    let link = link(deps, notice.project_id, side.path(), episode.id);
    let number_str = episode.number_str();
    let mut vars = episode_vars(
        &episode,
        &link,
        &or(episode.state_name.clone(), "Not Set"),
        episode.state_color.as_deref(),
    );
    let (count_key, label_key) = match side {
        Side::Incident => ("incidentCount", "incidentCountLabel"),
        Side::Alert => ("alertCount", "alertCountLabel"),
    };
    put(&mut vars, count_key, count.to_string());
    put(
        &mut vars,
        label_key,
        if count == 1 {
            member.to_string()
        } else {
            format!("{member}s")
        },
    );
    put(&mut vars, "remainingCount", remaining.to_string());
    put(
        &mut vars,
        "hasMore",
        if remaining > 0 { "true" } else { "false" },
    );
    let label = if count == 1 {
        format!("1 new {member}")
    } else {
        format!("{count} new {member}s")
    };
    let summary = if count == 1 {
        format!(
            "1 new {member} was added to {} {number_str} ({}).",
            side.noun(),
            episode.title
        )
    } else {
        format!(
            "{count} new {member}s were added to {} {number_str} ({}).",
            side.noun(),
            episode.title
        )
    };
    let (event_type, template, whatsapp_id, count_param) = match side {
        Side::Incident => (
            EVENT_INCIDENT_ADDED_TO_EPISODE,
            "IncidentEpisodeOwnerIncidentAdded.hbs",
            WhatsAppTemplateId::IncidentAddedToEpisodeOwnerNotification,
            "incident_count",
        ),
        Side::Alert => (
            EVENT_ALERT_ADDED_TO_EPISODE,
            "AlertEpisodeOwnerAlertAdded.hbs",
            WhatsAppTemplateId::AlertAddedToEpisodeOwnerNotification,
            "alert_count",
        ),
    };
    let told = Told {
        event_type,
        subject: format!("[Episode {number_str}] {label} added - {}", episode.title),
        template,
        sms_sentence: summary.clone(),
        call: call(&summary),
        push: OwnerPush::generic(
            format!("{label} added to Episode {number_str}"),
            format!("{summary} Click to view the episode."),
            Some(&link),
        )
        .with_tag(match side {
            Side::Incident => "incident-added-to-episode",
            Side::Alert => "alert-added-to-episode",
        }),
        whatsapp: whatsapp(
            whatsapp_id,
            &[
                ("episode_title", episode.title.clone()),
                ("episode_number", episode.display_number()),
                ("episode_link", link.clone()),
                (count_param, count.to_string()),
            ],
        ),
        about: side.about(episode.id),
    };
    let mut words = words(told, vars, Vec::new());
    words.listed = Some(Listed {
        key: list_key,
        items,
    });
    let told_of = if count == 1 {
        format!("1 {member}")
    } else {
        format!("{count} {member}s")
    };
    Ok(Prepared::same(
        words,
        Some(feed(
            side.feed(),
            YELLOW_500,
            Sentence::MembersAdded(member, u64::try_from(count).unwrap_or(0)),
            Naming::ToldOf(told_of),
        )),
    ))
}

/// `IncidentEpisodeOwners/SendIncidentAddedNotification`, `AlertEpisodeOwners/
/// SendAlertAddedNotification`, read again from the batch's first member and its size.
pub(super) async fn members_added(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let members = read_batch(&deps.pool, notice).await?;
    prepare_batch(deps, notice, &members).await
}
