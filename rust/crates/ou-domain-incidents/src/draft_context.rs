//! What "Generate with AI" reads of a record before it asks for a draft: the reading halves of
//! Node's `IncidentAIContextBuilder`, `AlertAIContextBuilder`, `IncidentEpisodeAIContextBuilder`
//! and `ScheduledMaintenanceAIContextBuilder`, with `CallSummaryContext.readForIncident` and
//! `AiContextReader.read`.
//!
//! The record and the project's AI context are OneUptime's own reads, as Node's are (`isRoot`).
//! Its state timeline, its calls (an incident's) and its notes are read as the person the draft
//! is for may read them (`readContextRows`): with their permissions, the record's privacy and
//! its labels, through [`PgService`]; a person who may not read one of these gets a draft
//! written without it, not a refusal. Public notes are the published ones - what subscribers
//! were told. An episode's incidents are the ones the person may read.
//!
//! What was said in the record's Slack and Microsoft Teams channels since it began is added to
//! an incident's postmortem and notes and to an episode's postmortem, for a reader of its
//! internal notes (`getWorkspaceMessagesForIncident`).
//!
//! A runbook's AI step is told of the record its run is linked to from the same data, without
//! its internal notes and channels: everyone who may open the runbook's runs reads what it
//! writes ([`DraftContextReader::for_everyone`]).
//!
//! The prompts these feed are [`crate::draft_prompts`].

use crate::draft_prompts::{
    describe_transcript_info, deserialize_transcript, read_call_summary, read_transcript_info,
    transcript_info_of, video_call_label, AlertDraftData, DraftCall, DraftChannelMessage,
    DraftNote, DraftPerson, DraftStateChange, EpisodeDraftData, EpisodeMemberIncident,
    IncidentDraftData, MaintenanceDraftData,
};
use crate::state::DomainError;
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How many notes of each kind a draft reads (and state changes: `LIMIT 100` in
/// `RecordTables::timeline_sql`): of a longer record the newest, told oldest first.
const CONTEXT_ROW_LIMIT: u32 = 100;
/// How many of an episode's incidents its postmortem reads.
const EPISODE_MEMBER_LIMIT: i64 = 50;
/// How many messages of each of a record's channels a draft reads.
const CHANNEL_MESSAGE_LIMIT: usize = 500;
/// How many of an incident's calls its postmortem reads (`MAX_CALLS`).
const MAX_CALLS: i64 = 20;

fn db(err: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("Database error: {err}"))
}

/// The tables a record's draft reads besides its own: its state timeline's and its notes'.
struct RecordTables {
    /// The column naming the record in the tables of its parts: `"incidentId"`.
    key: &'static str,
    /// Its state timeline: `"IncidentStateTimeline"`.
    timeline: &'static str,
    /// Its newest state changes, newest first, with the state's name and who changed it (`$1`
    /// the record), of which the reader's are kept.
    timeline_sql: &'static str,
    /// Its internal notes: `"IncidentInternalNote"`.
    internal_notes: &'static str,
    /// Its public notes, when it has them: `"IncidentPublicNote"`.
    public_notes: Option<&'static str>,
}

const INCIDENT: RecordTables = RecordTables {
    key: "incidentId",
    timeline: "IncidentStateTimeline",
    timeline_sql: r#"SELECT t."_id", t."startsAt", t."rootCause" AS root_cause, s."name" AS state_name,
                            u."name" AS user_name, u."email" AS user_email
                     FROM "IncidentStateTimeline" t
                     LEFT JOIN "IncidentState" s
                       ON s."_id" = t."incidentStateId" AND s."deletedAt" IS NULL
                     LEFT JOIN "User" u
                       ON u."_id" = t."createdByUserId" AND u."deletedAt" IS NULL
                     WHERE t."incidentId" = $1 AND t."deletedAt" IS NULL
                     ORDER BY t."startsAt" DESC, t."_id" DESC
                     LIMIT 100"#,
    internal_notes: "IncidentInternalNote",
    public_notes: Some("IncidentPublicNote"),
};

const ALERT: RecordTables = RecordTables {
    key: "alertId",
    timeline: "AlertStateTimeline",
    timeline_sql: r#"SELECT t."_id", t."startsAt", t."rootCause" AS root_cause, s."name" AS state_name,
                            u."name" AS user_name, u."email" AS user_email
                     FROM "AlertStateTimeline" t
                     LEFT JOIN "AlertState" s
                       ON s."_id" = t."alertStateId" AND s."deletedAt" IS NULL
                     LEFT JOIN "User" u
                       ON u."_id" = t."createdByUserId" AND u."deletedAt" IS NULL
                     WHERE t."alertId" = $1 AND t."deletedAt" IS NULL
                     ORDER BY t."startsAt" DESC, t."_id" DESC
                     LIMIT 100"#,
    internal_notes: "AlertInternalNote",
    public_notes: None,
};

const INCIDENT_EPISODE: RecordTables = RecordTables {
    key: "incidentEpisodeId",
    timeline: "IncidentEpisodeStateTimeline",
    timeline_sql: r#"SELECT t."_id", t."startsAt", t."rootCause" AS root_cause, s."name" AS state_name,
                            u."name" AS user_name, u."email" AS user_email
                     FROM "IncidentEpisodeStateTimeline" t
                     LEFT JOIN "IncidentState" s
                       ON s."_id" = t."incidentStateId" AND s."deletedAt" IS NULL
                     LEFT JOIN "User" u
                       ON u."_id" = t."createdByUserId" AND u."deletedAt" IS NULL
                     WHERE t."incidentEpisodeId" = $1 AND t."deletedAt" IS NULL
                     ORDER BY t."startsAt" DESC, t."_id" DESC
                     LIMIT 100"#,
    internal_notes: "IncidentEpisodeInternalNote",
    public_notes: None,
};

const SCHEDULED_MAINTENANCE: RecordTables = RecordTables {
    key: "scheduledMaintenanceId",
    timeline: "ScheduledMaintenanceStateTimeline",
    // A maintenance event's state change notes no root cause.
    timeline_sql: r#"SELECT t."_id", t."startsAt", NULL::text AS root_cause, s."name" AS state_name,
                            u."name" AS user_name, u."email" AS user_email
                     FROM "ScheduledMaintenanceStateTimeline" t
                     LEFT JOIN "ScheduledMaintenanceState" s
                       ON s."_id" = t."scheduledMaintenanceStateId" AND s."deletedAt" IS NULL
                     LEFT JOIN "User" u
                       ON u."_id" = t."createdByUserId" AND u."deletedAt" IS NULL
                     WHERE t."scheduledMaintenanceId" = $1 AND t."deletedAt" IS NULL
                     ORDER BY t."startsAt" DESC, t."_id" DESC
                     LIMIT 100"#,
    internal_notes: "ScheduledMaintenanceInternalNote",
    public_notes: Some("ScheduledMaintenancePublicNote"),
};

/// Reads a record's draft data: OneUptime's own reads on `pool`, the reader's through
/// `service`.
pub struct DraftContextReader<'a> {
    pool: &'a PgPool,
    service: &'a PgService,
    reader: &'a InteractionProps,
    /// `None` where neither its channels nor its internal notes are read.
    channels: Option<&'a LiveWorkspaceMessaging>,
}

impl std::fmt::Debug for DraftContextReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DraftContextReader")
            .field("reader_user_id", &self.reader.user_id)
            .finish_non_exhaustive()
    }
}

impl<'a> DraftContextReader<'a> {
    /// A reader of drafts' data for `reader`, which reads channels through `channels`.
    pub fn new(
        pool: &'a PgPool,
        service: &'a PgService,
        reader: &'a InteractionProps,
        channels: &'a LiveWorkspaceMessaging,
    ) -> Self {
        Self {
            pool,
            service,
            reader,
            channels: Some(channels),
        }
    }

    /// A reader of what a record tells everyone who may see it: neither its internal notes nor
    /// what was said in its channels.
    pub fn for_everyone(
        pool: &'a PgPool,
        service: &'a PgService,
        reader: &'a InteractionProps,
    ) -> Self {
        Self {
            pool,
            service,
            reader,
            channels: None,
        }
    }

    /// What was said in the channels of the record `id` (`postUpdatesToWorkspaceChannels`) since
    /// it began, for a reader of its internal notes: a permission to read internal notes may
    /// reach those of other records alone.
    async fn channel_messages(
        &self,
        tables: &RecordTables,
        id: Uuid,
        record: &sqlx::postgres::PgRow,
    ) -> Result<Vec<DraftChannelMessage>, DomainError> {
        let (Some(messaging), Ok(project_id), Ok(Some(channels))) = (
            self.channels,
            record.try_get::<Uuid, _>("projectId"),
            record.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels"),
        ) else {
            return Ok(Vec::new());
        };
        let notes = find_table(tables.internal_notes).ok_or_else(|| {
            DomainError::Internal(format!("{} table metadata missing", tables.internal_notes))
        })?;
        let note = json!({ tables.key: id, "projectId": project_id });
        match self.service.would_read(notes, &note, self.reader).await {
            Ok(true) => {}
            Ok(false) | Err(DbError::NotAuthorized(_)) => return Ok(Vec::new()),
            Err(err) => return Err(DomainError::from(err)),
        }
        let messages = messaging
            .channel_messages(
                &project_id.to_string(),
                &channels,
                CHANNEL_MESSAGE_LIMIT,
                time(record, "createdAt"),
            )
            .await;
        Ok(messages
            .into_iter()
            .map(|message| DraftChannelMessage {
                text: message.text,
                user_id: message.user_id,
                username: message.username,
                timestamp: message.timestamp,
            })
            .collect())
    }

    /// An incident's data (`buildIncidentContext`), its calls with it for a postmortem
    /// (`includeCalls`); `None` when there is no such incident.
    pub async fn incident(
        &self,
        incident_id: Uuid,
        include_calls: bool,
    ) -> Result<Option<IncidentDraftData>, DomainError> {
        let row = sqlx::query(
            r#"SELECT i."title", i."description", i."createdAt", i."rootCause",
                      i."remediationNotes", i."projectId", i."postUpdatesToWorkspaceChannels",
                      sev."name" AS severity_name, st."name" AS state_name
               FROM "Incident" i
               LEFT JOIN "IncidentSeverity" sev
                 ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
               LEFT JOIN "IncidentState" st
                 ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
               WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else {
            return Ok(None);
        };

        let internal_notes = self.notes(&INCIDENT, incident_id, false).await?;
        let public_notes = self.notes(&INCIDENT, incident_id, true).await?;
        let channel_messages = self.channel_messages(&INCIDENT, incident_id, &row).await?;
        let mut data = IncidentDraftData {
            title: text(&row, "title"),
            description: text(&row, "description"),
            severity_name: text(&row, "severity_name"),
            state_name: text(&row, "state_name"),
            created_at: time(&row, "createdAt"),
            monitor_names: self
                .names(
                    r#"SELECT m."name" FROM "IncidentMonitor" j
                       JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
                       WHERE j."incidentId" = $1 ORDER BY m."name", m."_id""#,
                    incident_id,
                )
                .await?,
            slo_names: self
                .names(
                    r#"SELECT o."name" FROM "IncidentServiceLevelObjective" j
                       JOIN "ServiceLevelObjective" o
                         ON o."_id" = j."serviceLevelObjectiveId" AND o."deletedAt" IS NULL
                       WHERE j."incidentId" = $1 ORDER BY o."name", o."_id""#,
                    incident_id,
                )
                .await?,
            label_names: self
                .names(
                    r#"SELECT l."name" FROM "IncidentLabel" j
                       JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                       WHERE j."incidentId" = $1 ORDER BY l."name", l."_id""#,
                    incident_id,
                )
                .await?,
            root_cause: text(&row, "rootCause"),
            remediation_notes: text(&row, "remediationNotes"),
            state_timeline: self.state_timeline(&INCIDENT, incident_id).await?,
            internal_notes: internal_notes.unwrap_or_default(),
            public_notes: public_notes.unwrap_or_default(),
            channel_messages,
            ..IncidentDraftData::default()
        };
        if include_calls {
            data.calls = self.incident_calls(incident_id).await;
        }
        Ok(Some(data))
    }

    /// An alert's data (`buildAlertContext`); `None` when there is no such alert.
    pub async fn alert(&self, alert_id: Uuid) -> Result<Option<AlertDraftData>, DomainError> {
        let row = sqlx::query(
            r#"SELECT a."title", a."description", a."createdAt", a."rootCause",
                      a."remediationNotes", sev."name" AS severity_name,
                      st."name" AS state_name, m."_id" AS monitor_id,
                      m."name" AS monitor_name
               FROM "Alert" a
               LEFT JOIN "AlertSeverity" sev
                 ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
               LEFT JOIN "AlertState" st
                 ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
               LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
               WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let has_monitor = row
            .try_get::<Option<Uuid>, _>("monitor_id")
            .ok()
            .flatten()
            .is_some();
        let internal_notes = self
            .notes(&ALERT, alert_id, false)
            .await?
            .unwrap_or_default();
        Ok(Some(AlertDraftData {
            title: text(&row, "title"),
            description: text(&row, "description"),
            severity_name: text(&row, "severity_name"),
            state_name: text(&row, "state_name"),
            created_at: time(&row, "createdAt"),
            monitor_name: has_monitor.then(|| text(&row, "monitor_name").unwrap_or_default()),
            slo_names: self
                .names(
                    r#"SELECT o."name" FROM "AlertServiceLevelObjective" j
                       JOIN "ServiceLevelObjective" o
                         ON o."_id" = j."serviceLevelObjectiveId" AND o."deletedAt" IS NULL
                       WHERE j."alertId" = $1 ORDER BY o."name", o."_id""#,
                    alert_id,
                )
                .await?,
            label_names: self
                .names(
                    r#"SELECT l."name" FROM "AlertLabel" j
                       JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                       WHERE j."alertId" = $1 ORDER BY l."name", l."_id""#,
                    alert_id,
                )
                .await?,
            root_cause: text(&row, "rootCause"),
            remediation_notes: text(&row, "remediationNotes"),
            state_timeline: self.state_timeline(&ALERT, alert_id).await?,
            internal_notes,
        }))
    }

    /// An incident episode's data (`buildEpisodeContext`); `None` when there is no such
    /// episode.
    pub async fn episode(&self, episode_id: Uuid) -> Result<Option<EpisodeDraftData>, DomainError> {
        let row = sqlx::query(
            r#"SELECT e."title", e."description", e."createdAt", e."rootCause",
                      e."remediationNotes", e."episodeNumber", e."episodeNumberWithPrefix",
                      e."projectId", e."postUpdatesToWorkspaceChannels",
                      sev."name" AS severity_name, st."name" AS state_name
               FROM "IncidentEpisode" e
               LEFT JOIN "IncidentSeverity" sev
                 ON sev."_id" = e."incidentSeverityId" AND sev."deletedAt" IS NULL
               LEFT JOIN "IncidentState" st
                 ON st."_id" = e."currentIncidentStateId" AND st."deletedAt" IS NULL
               WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
        )
        .bind(episode_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let internal_notes = self.notes(&INCIDENT_EPISODE, episode_id, false).await?;
        let channel_messages = self
            .channel_messages(&INCIDENT_EPISODE, episode_id, &row)
            .await?;
        Ok(Some(EpisodeDraftData {
            episode_number: row
                .try_get::<Option<i32>, _>("episodeNumber")
                .ok()
                .flatten()
                .map(i64::from),
            episode_number_with_prefix: text(&row, "episodeNumberWithPrefix"),
            title: text(&row, "title"),
            description: text(&row, "description"),
            severity_name: text(&row, "severity_name"),
            state_name: text(&row, "state_name"),
            created_at: time(&row, "createdAt"),
            label_names: self
                .names(
                    r#"SELECT l."name" FROM "IncidentEpisodeLabel" j
                       JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                       WHERE j."incidentEpisodeId" = $1 ORDER BY l."name", l."_id""#,
                    episode_id,
                )
                .await?,
            root_cause: text(&row, "rootCause"),
            remediation_notes: text(&row, "remediationNotes"),
            member_incidents: self.episode_members(episode_id).await?,
            state_timeline: self.state_timeline(&INCIDENT_EPISODE, episode_id).await?,
            internal_notes: internal_notes.unwrap_or_default(),
            channel_messages,
        }))
    }

    /// A scheduled maintenance event's data (`buildScheduledMaintenanceContext`); `None` when
    /// there is no such event.
    pub async fn scheduled_maintenance(
        &self,
        scheduled_maintenance_id: Uuid,
    ) -> Result<Option<MaintenanceDraftData>, DomainError> {
        let row = sqlx::query(
            r#"SELECT sm."title", sm."description", sm."createdAt", sm."startsAt", sm."endsAt",
                      st."name" AS state_name
               FROM "ScheduledMaintenance" sm
               LEFT JOIN "ScheduledMaintenanceState" st
                 ON st."_id" = sm."currentScheduledMaintenanceStateId"
                AND st."deletedAt" IS NULL
               WHERE sm."_id" = $1 AND sm."deletedAt" IS NULL"#,
        )
        .bind(scheduled_maintenance_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let internal_notes = self
            .notes(&SCHEDULED_MAINTENANCE, scheduled_maintenance_id, false)
            .await?;
        let public_notes = self
            .notes(&SCHEDULED_MAINTENANCE, scheduled_maintenance_id, true)
            .await?;
        Ok(Some(MaintenanceDraftData {
            title: text(&row, "title"),
            description: text(&row, "description"),
            state_name: text(&row, "state_name"),
            starts_at: time(&row, "startsAt"),
            ends_at: time(&row, "endsAt"),
            created_at: time(&row, "createdAt"),
            monitor_names: self
                .names(
                    r#"SELECT m."name" FROM "ScheduledMaintenanceMonitor" j
                       JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
                       WHERE j."scheduledMaintenanceId" = $1 ORDER BY m."name", m."_id""#,
                    scheduled_maintenance_id,
                )
                .await?,
            label_names: self
                .names(
                    r#"SELECT l."name" FROM "ScheduledMaintenanceLabel" j
                       JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                       WHERE j."scheduledMaintenanceId" = $1 ORDER BY l."name", l."_id""#,
                    scheduled_maintenance_id,
                )
                .await?,
            state_timeline: self
                .state_timeline(&SCHEDULED_MAINTENANCE, scheduled_maintenance_id)
                .await?,
            internal_notes: internal_notes.unwrap_or_default(),
            public_notes: public_notes.unwrap_or_default(),
        }))
    }

    /// The project's own AI context, as stored (`AiContextReader.readProjectContext`): read
    /// as OneUptime's own; one that cannot be read is none, and the draft is written without
    /// it.
    pub async fn project_ai_context(&self, project_id: Uuid) -> Option<String> {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "aiContext" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .ok()
        .flatten()
        .flatten()
    }

    /// Names, one a row, as `sql` lists them for `id`.
    async fn names(&self, sql: &'static str, id: Uuid) -> Result<Vec<String>, DomainError> {
        sqlx::query_scalar::<_, String>(sql)
            .bind(id)
            .fetch_all(self.pool)
            .await
            .map_err(db)
    }

    /// Of these rows of a part of the record, the ones that the reader may read: none when they
    /// may read none of that kind.
    async fn readable_parts(
        &self,
        table_name: &'static str,
        ids: Vec<Uuid>,
    ) -> Result<HashSet<Uuid>, DomainError> {
        let table = find_table(table_name)
            .ok_or_else(|| DomainError::Internal(format!("{table_name} table metadata missing")))?;
        match self.service.ids_read_among(table, &ids, self.reader).await {
            Ok(readable) => Ok(readable.into_iter().collect()),
            Err(DbError::NotAuthorized(_)) => Ok(HashSet::new()),
            Err(err) => Err(DomainError::from(err)),
        }
    }

    /// The record's newest state changes, oldest first, for who may read its state timeline.
    async fn state_timeline(
        &self,
        tables: &RecordTables,
        id: Uuid,
    ) -> Result<Vec<DraftStateChange>, DomainError> {
        let rows = sqlx::query(tables.timeline_sql)
            .bind(id)
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
        let readable = self
            .readable_parts(tables.timeline, rows.iter().filter_map(id_of).collect())
            .await?;
        Ok(rows
            .iter()
            .rev()
            .filter(|row| id_of(row).is_some_and(|id| readable.contains(&id)))
            .map(|row| DraftStateChange {
                starts_at: time(row, "startsAt"),
                state_name: text(row, "state_name"),
                changed_by: DraftPerson {
                    name: text(row, "user_name"),
                    email: text(row, "user_email"),
                },
                root_cause: text(row, "root_cause"),
            })
            .collect())
    }

    /// The record's internal notes, in the order they belong in - a message saved from a chat
    /// when it was written there - or its published public notes, oldest first: the newest of
    /// them, as the reader may read them (`readContextRows`). `None` when they may read none of
    /// that kind.
    async fn notes(
        &self,
        tables: &RecordTables,
        id: Uuid,
        public: bool,
    ) -> Result<Option<Vec<DraftNote>>, DomainError> {
        let table_name = if public {
            match tables.public_notes {
                Some(table_name) => table_name,
                None => return Ok(None),
            }
        } else if self.channels.is_none() {
            return Ok(None);
        } else {
            tables.internal_notes
        };
        let table = find_table(table_name)
            .ok_or_else(|| DomainError::Internal(format!("{table_name} table metadata missing")))?;
        let mut query = Map::new();
        query.insert(tables.key.to_string(), json!(id.to_string()));
        let mut select = Map::new();
        for column in ["_id", "note", "createdAt", "postedAt"] {
            select.insert(column.to_string(), json!(true));
        }
        select.insert(
            "createdByUser".to_string(),
            json!({ "name": true, "email": true }),
        );
        let mut sort = Map::new();
        if public {
            // What subscribers were told: a note waiting for approval, or rejected, was told
            // to nobody, and must not reappear in a note drafted from this.
            query.insert("isPublished".to_string(), json!(true));
            sort.insert("createdAt".to_string(), json!("DESC"));
        } else {
            select.insert("savedFromChatMessage".to_string(), json!(true));
            sort.insert("postedAt".to_string(), json!("DESC"));
        }
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                CONTEXT_ROW_LIMIT,
                self.reader,
                false,
            )
            .await;
        match found {
            Ok(found) => Ok(Some(found.rows.iter().rev().map(note_of).collect())),
            // One who may not read this kind of note gets a draft written without it.
            Err(DbError::NotAuthorized(_)) => Ok(None),
            Err(err) => Err(DomainError::from(err)),
        }
    }

    /// An episode's incidents, oldest membership first, as the reader may read them
    /// (`keepReadableMembers`).
    async fn episode_members(
        &self,
        episode_id: Uuid,
    ) -> Result<Vec<EpisodeMemberIncident>, DomainError> {
        let rows = sqlx::query(
            r#"SELECT i."_id" AS incident_id, i."incidentNumber", i."incidentNumberWithPrefix",
                      i."title", i."description", i."createdAt", i."rootCause",
                      i."remediationNotes", sev."name" AS severity_name,
                      st."name" AS state_name
               FROM "IncidentEpisodeMember" em
               LEFT JOIN "Incident" i ON i."_id" = em."incidentId" AND i."deletedAt" IS NULL
               LEFT JOIN "IncidentSeverity" sev
                 ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
               LEFT JOIN "IncidentState" st
                 ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
               WHERE em."incidentEpisodeId" = $1 AND em."deletedAt" IS NULL
               ORDER BY em."createdAt" ASC, em."_id" ASC
               LIMIT $2"#,
        )
        .bind(episode_id)
        .bind(EPISODE_MEMBER_LIMIT)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let members: Vec<(Uuid, EpisodeMemberIncident)> = rows
            .iter()
            .filter_map(|row| {
                let incident_id: Uuid = row.try_get::<Option<Uuid>, _>("incident_id").ok()??;
                Some((
                    incident_id,
                    EpisodeMemberIncident {
                        number: row
                            .try_get::<Option<i32>, _>("incidentNumber")
                            .ok()
                            .flatten()
                            .map(i64::from),
                        number_with_prefix: text(row, "incidentNumberWithPrefix"),
                        title: text(row, "title"),
                        description: text(row, "description"),
                        created_at: time(row, "createdAt"),
                        root_cause: text(row, "rootCause"),
                        remediation_notes: text(row, "remediationNotes"),
                        severity_name: text(row, "severity_name"),
                        state_name: text(row, "state_name"),
                        monitor_names: Vec::new(),
                    },
                ))
            })
            .collect();
        if members.is_empty() {
            return Ok(Vec::new());
        }

        let readable = self
            .readable_incidents(members.iter().map(|(id, _)| *id).collect())
            .await?;
        let mut members: Vec<(Uuid, EpisodeMemberIncident)> = members
            .into_iter()
            .filter(|(id, _)| readable.contains(id))
            .collect();
        if members.is_empty() {
            return Ok(Vec::new());
        }

        let ids: Vec<Uuid> = members.iter().map(|(id, _)| *id).collect();
        let monitor_rows = sqlx::query(
            r#"SELECT j."incidentId" AS incident_id, m."name"
               FROM "IncidentMonitor" j
               JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
               WHERE j."incidentId" = ANY($1)
               ORDER BY m."name", m."_id""#,
        )
        .bind(&ids)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let mut monitors: HashMap<Uuid, Vec<String>> = HashMap::new();
        for row in &monitor_rows {
            if let (Ok(incident_id), Some(name)) =
                (row.try_get::<Uuid, _>("incident_id"), text(row, "name"))
            {
                monitors.entry(incident_id).or_default().push(name);
            }
        }
        for (id, member) in &mut members {
            member.monitor_names = monitors.remove(id).unwrap_or_default();
        }
        Ok(members.into_iter().map(|(_, member)| member).collect())
    }

    /// Which of `ids` the reader may read: its labels, owners, privacy. One who may not read
    /// incidents reads none of them.
    async fn readable_incidents(&self, ids: Vec<Uuid>) -> Result<HashSet<Uuid>, DomainError> {
        let table = find_table("Incident")
            .ok_or_else(|| DomainError::Internal("Incident table metadata missing".to_string()))?;
        let wanted: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let limit = u32::try_from(wanted.len()).unwrap_or(u32::MAX);
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": wanted }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), json!(true));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                limit,
                self.reader,
                false,
            )
            .await;
        match found {
            Ok(found) => Ok(found
                .rows
                .iter()
                .filter_map(|row| row_text(row, "_id"))
                .filter_map(|id| Uuid::parse_str(&id).ok())
                .collect()),
            Err(DbError::NotAuthorized(_)) => Ok(HashSet::new()),
            Err(err) => Err(DomainError::from(err)),
        }
    }

    /// The incident's calls that have a transcript, oldest first, as a postmortem reads them
    /// (`CallSummaryContext.readForIncident`), for who may read its calls: what OneUptime AI
    /// read in each, or its transcript when it has not read it. Calls that cannot be read leave
    /// the draft without them.
    async fn incident_calls(&self, incident_id: Uuid) -> Vec<DraftCall> {
        let rows = sqlx::query(
            r#"SELECT c."_id", c."provider", c."title", c."transcript", c."transcriptInfo",
                      c."callSummary", c."callSummaryStatus", c."rootCauseSuggestionStatus",
                      v."name" AS connection_name
               FROM "IncidentVideoCall" c
               LEFT JOIN "VideoCallConnection" v
                 ON v."_id" = c."videoCallConnectionId" AND v."deletedAt" IS NULL
               WHERE c."incidentId" = $1 AND c."deletedAt" IS NULL
                 AND c."transcriptAddedAt" IS NOT NULL
               ORDER BY c."createdAt" ASC, c."_id" ASC
               LIMIT $2"#,
        )
        .bind(incident_id)
        .bind(MAX_CALLS)
        .fetch_all(self.pool)
        .await;
        let Ok(rows) = rows else {
            return Vec::new();
        };
        let ids = rows.iter().filter_map(id_of).collect();
        let Ok(readable) = self.readable_parts("IncidentVideoCall", ids).await else {
            return Vec::new();
        };
        rows.iter()
            .filter(|row| id_of(row).is_some_and(|id| readable.contains(&id)))
            .filter_map(|row| {
                let transcript = text(row, "transcript").filter(|t| !t.trim().is_empty())?;
                let summary = if text(row, "callSummaryStatus").as_deref() == Some("Ready") {
                    read_call_summary(json_value(row, "callSummary").as_ref())
                } else {
                    None
                };
                let lines = deserialize_transcript(Some(&transcript));
                let info = read_transcript_info(json_value(row, "transcriptInfo").as_ref())
                    .unwrap_or_else(|| transcript_info_of(&lines));
                Some(DraftCall {
                    call_label: video_call_label(
                        text(row, "provider").as_deref(),
                        text(row, "title").as_deref(),
                        text(row, "connection_name").as_deref(),
                    ),
                    details: describe_transcript_info(&info),
                    transcript_lines: if summary.is_none() { lines } else { Vec::new() },
                    summary,
                    suggestion_status: text(row, "rootCauseSuggestionStatus"),
                })
            })
            .collect()
    }
}

/// A note, as [`PgService`] read it.
fn note_of(row: &PgRow) -> DraftNote {
    let created_by = row.get("createdByUser").and_then(Value::as_object);
    let person_field = |key: &str| -> Option<String> {
        created_by
            .and_then(|user| user.get(key))
            .and_then(wire_text)
            .map(str::to_string)
    };
    DraftNote {
        note: row_text(row, "note"),
        created_at: row_time(row, "createdAt"),
        posted_at: row_time(row, "postedAt"),
        saved_from_chat_message: row
            .get("savedFromChatMessage")
            .filter(|value| value.is_object())
            .cloned(),
        created_by: DraftPerson {
            name: person_field("name"),
            email: person_field("email"),
        },
    }
}

/// A text as the wire carries it: itself, or a typed value's `value` (`{"_type": "Email",
/// "value": ...}`).
fn wire_text(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))
}

fn row_text(row: &PgRow, key: &str) -> Option<String> {
    row.get(key).and_then(wire_text).map(str::to_string)
}

fn row_time(row: &PgRow, key: &str) -> Option<DateTime<Utc>> {
    row.get(key).and_then(crate::hooks::moment_of)
}

/// The row's own id.
fn id_of(row: &sqlx::postgres::PgRow) -> Option<Uuid> {
    row.try_get("_id").ok()
}

/// A text column; `None` for NULL.
fn text(row: &sqlx::postgres::PgRow, key: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(key).ok().flatten()
}

/// A time column; `None` for NULL.
fn time(row: &sqlx::postgres::PgRow, key: &str) -> Option<DateTime<Utc>> {
    row.try_get::<Option<DateTime<Utc>>, _>(key).ok().flatten()
}

/// A JSON column; `None` for NULL.
fn json_value(row: &sqlx::postgres::PgRow, key: &str) -> Option<Value> {
    row.try_get::<Option<Value>, _>(key).ok().flatten()
}
