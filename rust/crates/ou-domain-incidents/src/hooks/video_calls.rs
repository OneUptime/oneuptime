//! The hooks of incidents' and alerts' video calls that tell of them (Node's
//! `IncidentVideoCallService` and `AlertVideoCallService`: `onCreateSuccess`, `onBeforeDelete` and
//! `onDeleteSuccess`, with `EventVideoCall.announce`).
//!
//! - A call that starts is said where its record's updates go: in its feed, and from there in the
//!   record's Slack and Microsoft Teams channels and chats, opening with whoever started it, with a
//!   Join call button under it. Beside it, the feed says which rule started it, and with which
//!   connection. Saying it never fails the call: the call exists whether or not it could be said.
//! - An incident's call that is deleted takes its transcript with it, and what OneUptime AI read
//!   in it: its posts in the incident's feed and channels are deleted once the call is, and the
//!   feed says who removed the call (`IncidentCallTranscriptRemoval.takeBackDeletedCall`).
//!
//! What a create fills in before the call is saved - the meeting it starts - is
//! `ou_notifications::video_calls::VideoCallCreateHooks`'.

use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{
    find_table, CarryForward, DbError, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, PgHookRegistry, PgRow, PgService,
};
use ou_model_hooks::feed::GREEN_500;
use ou_model_hooks::incident_feed::FeedApiKeyActor;
use ou_model_hooks::record_entries::{display_number, RecordEntry, RecordFeeds};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::IncidentsHookDeps;
use crate::call_transcripts::removal::{calls_with_transcripts, DeletedCall};
use crate::call_transcripts::CallTranscriptsRelay;
use crate::video_call_messages::{
    join_button_blocks, started_feed_markdown, started_more_information, VideoCallAnnouncement,
    CUSTOM_LINK,
};

/// `IncidentFeedEventType.VideoCallStarted`, `AlertFeedEventType.VideoCallStarted`.
const VIDEO_CALL_STARTED: &str = "VideoCallStarted";

/// What a call's provider is asked when it records the call and OneUptime is to get its
/// transcript once it is over (`CallTranscriptFetchStatus.Waiting`).
const WAITING_FOR_TRANSCRIPT: &str = "Waiting";

/// Registers the hooks of both kinds of calls.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    for of in [CallOf::Incident, CallOf::Alert] {
        registry.register_additional(
            of.call_table(),
            Arc::new(VideoCallHooks {
                of,
                feeds: deps.feeds(),
                transcripts: deps.call_transcripts.clone(),
                postgres: deps.postgres.clone(),
            }),
        )?;
    }
    Ok(())
}

/// Whose calls: an incident's or an alert's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallOf {
    Incident,
    Alert,
}

impl CallOf {
    fn call_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentVideoCall",
            Self::Alert => "AlertVideoCall",
        }
    }

    /// The record's table, and what its feed calls one (`EventVideoCall.getEventNoun`).
    fn record(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    /// The column of a call that names its record.
    fn record_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
        }
    }

    /// The column of the record's number, whose prefixed form is `<column>WithPrefix`.
    fn number_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentNumber",
            Self::Alert => "alertNumber",
        }
    }

    fn event_type(self) -> WorkspaceEventType {
        match self {
            Self::Incident => WorkspaceEventType::Incident,
            Self::Alert => WorkspaceEventType::Alert,
        }
    }
}

/// A call as it was saved, for saying that it started.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StartedCall {
    record_id: Uuid,
    provider: String,
    join_url: String,
    title: Option<String>,
    connection_id: Option<Uuid>,
    rule_id: Option<Uuid>,
    /// The person who started it, when a person did.
    user_id: Option<String>,
    /// Whether OneUptime gets its transcript once it is over: the provider was asked to record
    /// and transcribe it.
    records_and_transcribes: bool,
}

impl StartedCall {
    /// The call `created` is, when it is one to say (`createdItem.incidentId && createdItem
    /// .provider && createdItem.joinUrl`).
    fn of(created: &PgRow, of: CallOf) -> Option<Self> {
        let text = |column: &str| {
            created
                .get(column)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let id = |column: &str| {
            created
                .get(column)
                .and_then(ou_db_pg::relation_id::read)
                .and_then(|id| Uuid::parse_str(&id).ok())
        };
        Some(Self {
            record_id: id(of.record_column())?,
            provider: text("provider")?,
            join_url: text("joinUrl")?,
            title: text("title"),
            connection_id: id("videoCallConnectionId"),
            rule_id: id("workspaceNotificationRuleId"),
            user_id: created
                .get("createdByUserId")
                .and_then(ou_db_pg::relation_id::read),
            records_and_transcribes: text("transcriptFetchStatus").as_deref()
                == Some(WAITING_FOR_TRANSCRIPT),
        })
    }
}

/// The hooks of one kind of call.
struct VideoCallHooks {
    of: CallOf,
    feeds: RecordFeeds,
    transcripts: CallTranscriptsRelay,
    postgres: Option<PgPool>,
}

/// One row of `table_name` read as OneUptime, with `columns`.
async fn read_row(
    service: &PgService,
    table_name: &str,
    id: Uuid,
    columns: &[&str],
) -> Result<Option<PgRow>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("No table is named {table_name}.")))?;
    let select: Map<String, Value> = columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    service
        .find_one_by_id(table, id, Some(&select), &InteractionProps::root())
        .await
}

/// The `name` of a row of `table_name`, when it has one.
async fn name_of(
    service: &PgService,
    table_name: &str,
    id: Option<Uuid>,
) -> Result<Option<String>, DbError> {
    let Some(id) = id else {
        return Ok(None);
    };
    let row = read_row(service, table_name, id, &["name"]).await?;
    Ok(row
        .as_ref()
        .and_then(|row| row.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string))
}

impl VideoCallHooks {
    /// `EventVideoCall.announce`: says the call in its record's feed and channels, with its Join
    /// call button. Never fails: one that cannot be said is logged.
    async fn announce(&self, service: &PgService, call: &StartedCall) {
        if let Err(error) = self.try_announce(service, call).await {
            tracing::error!(
                record_id = %call.record_id,
                %error,
                "Could not announce a video call"
            );
        }
    }

    async fn try_announce(&self, service: &PgService, call: &StartedCall) -> Result<(), DbError> {
        let number = self.of.number_column();
        let prefixed = format!("{number}WithPrefix");
        let record = read_row(
            service,
            self.of.record(),
            call.record_id,
            &["_id", "projectId", number, &prefixed],
        )
        .await?;
        let project_id = record
            .as_ref()
            .and_then(|record| record.get("projectId"))
            .and_then(ou_db_pg::relation_id::read);
        let (Some(record), Some(project_id)) = (record, project_id) else {
            return Err(DbError::BadData(format!("{} not found.", self.of.record())));
        };
        let workspace_record =
            WorkspaceRecord::new(project_id, self.of.event_type(), call.record_id.to_string());
        let shown = display_number(&record, number);
        let announcement = VideoCallAnnouncement {
            event_noun: self.of.record(),
            // `incidentNumberWithPrefix || "#" + incidentNumber`.
            event_number: if shown.is_empty() {
                "#".to_string()
            } else {
                shown
            },
            event_link: self.feeds.link(&workspace_record),
            provider: call.provider.clone(),
            join_url: call.join_url.clone(),
            // A provider's meeting is named for the record; only a person's own title is news.
            title: call.title.clone().filter(|_| call.provider == CUSTOM_LINK),
            connection_name: name_of(service, "VideoCallConnection", call.connection_id).await?,
            rule_name: name_of(service, "WorkspaceNotificationRule", call.rule_id).await?,
            started_by_person: call.user_id.is_some(),
            records_and_transcribes: call.records_and_transcribes,
        };
        let entry = RecordEntry::new(
            VIDEO_CALL_STARTED,
            started_feed_markdown(&announcement).into_string(),
        )
        .color(GREEN_500)
        .more_information(started_more_information(&announcement).map(|more| more.into_string()))
        // Led by whoever started the call: the entry's author.
        .made_by_actor(call.user_id.clone(), FeedApiKeyActor::default())
        .posted_with_author()
        .with_blocks(join_button_blocks(&call.provider, &call.join_url));
        self.feeds.write(service, &workspace_record, entry).await;
        Ok(())
    }

    /// The incident's calls of `ids` that have a transcript, or posts of what was read in one, as
    /// they are before the delete (`callsWithTranscripts`). None when they cannot be read: the
    /// delete goes on.
    async fn calls_with_transcripts(&self, ctx: HookContext<'_>, ids: &[Uuid]) -> Vec<DeletedCall> {
        let Some(pool) = self.postgres.as_ref().or(ctx.service.primary_pool()) else {
            return Vec::new();
        };
        match calls_with_transcripts(pool, ids).await {
            Ok(calls) => calls,
            Err(error) => {
                tracing::error!(%error, "Could not read the transcripts of the incident calls being deleted");
                Vec::new()
            }
        }
    }
}

#[async_trait]
impl ModelHooks for VideoCallHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(call) = StartedCall::of(&created, self.of) {
            self.announce(ctx.service, &call).await;
        }
        Ok(created)
    }

    /// An incident's call that goes takes its transcript with it, and what OneUptime AI read in
    /// it: the calls the delete takes are read now, while they are there, and the delete is held
    /// to them (`findRowsAndHoldDeleteToThem`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: ou_db_pg::DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if self.of != CallOf::Incident {
            return Ok(OnDelete::new(delete_by));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), json!(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        let calls = if ids.is_empty() {
            Vec::new()
        } else {
            self.calls_with_transcripts(ctx, &ids).await
        };
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(calls),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let calls = on_delete
            .carry_forward
            .take::<Vec<DeletedCall>>()
            .unwrap_or_default();
        if calls.is_empty() {
            return Ok(());
        }
        let Some(transcripts) = self.transcripts.get() else {
            tracing::error!(
                calls = calls.len(),
                "Could not take back what OneUptime AI read in a deleted incident call: this server has no call transcripts"
            );
            return Ok(());
        };
        let user_id = on_delete.delete_by.props.user_id.clone();
        for call in &calls {
            transcripts
                .take_back_deleted_call(call, user_id.as_deref())
                .await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_said_once_it_has_its_record_its_provider_and_its_link() {
        let record = Uuid::new_v4();
        let row = |value: Value| value.as_object().cloned().unwrap_or_default();
        let created = row(json!({
            "incidentId": record.to_string(),
            "provider": "Zoom",
            "joinUrl": "https://zoom.us/j/1",
            "title": "",
            "videoCallConnectionId": { "_type": "ObjectID", "value": record.to_string() },
            "createdByUserId": "u1",
            "transcriptFetchStatus": "Waiting",
        }));
        assert_eq!(
            StartedCall::of(&created, CallOf::Incident),
            Some(StartedCall {
                record_id: record,
                provider: "Zoom".to_string(),
                join_url: "https://zoom.us/j/1".to_string(),
                title: None,
                connection_id: Some(record),
                rule_id: None,
                user_id: Some("u1".to_string()),
                records_and_transcribes: true,
            })
        );
        // An alert's call names its alert; one with no link is not said.
        assert_eq!(StartedCall::of(&created, CallOf::Alert), None);
        let mut no_link = created;
        no_link.insert("joinUrl".to_string(), json!(""));
        assert_eq!(StartedCall::of(&no_link, CallOf::Incident), None);
    }
}
