//! A record that moved into another state, as its feed says it and its Slack, Microsoft Teams,
//! Mattermost and Matrix channels hear it (Node's `*StateTimelineService.onCreateSuccess`): the
//! entry, posted as a state change or, where the record is resolved or opened again by it, as that;
//! the record's Created card and its channels' topic drawn again; and its channels archived once it
//! is over. A state added to its history once that was over is said to be that: the record is in
//! another one.

use crate::entry_words::{
    archiving, cause, members_moved, state_added_to_history, state_changed, StateStage,
};
use crate::feed::{color_of, columns, text_of};
use crate::incident_feed::FeedApiKeyActor;
use crate::record_entries::{RecordEntry, RecordFeeds};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceUpdateKind};
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// Where a kind of record's states are, and the entry a change of them is.
struct Kind {
    table: &'static str,
    /// Its timeline, and there the columns of the record and of its state.
    timeline: [&'static str; 3],
    entry_type: &'static str,
    /// The state records start in, the one they are under way from, the one they are over from and
    /// the one they are complete from.
    flags: [&'static str; 4],
}

const CREATED_TO_RESOLVED: [&str; 4] = [
    "isCreatedState",
    "isAcknowledgedState",
    "isResolvedState",
    "isResolvedState",
];

fn kind_of(record: WorkspaceEventType) -> Option<Kind> {
    let kind = |table, timeline, entry_type, flags| {
        Some(Kind {
            table,
            timeline,
            entry_type,
            flags,
        })
    };
    match record {
        WorkspaceEventType::Incident => kind(
            "IncidentState",
            ["IncidentStateTimeline", "incidentId", "incidentStateId"],
            "IncidentStateChanged",
            CREATED_TO_RESOLVED,
        ),
        WorkspaceEventType::IncidentEpisode => kind(
            "IncidentState",
            [
                "IncidentEpisodeStateTimeline",
                "incidentEpisodeId",
                "incidentStateId",
            ],
            "EpisodeStateChanged",
            CREATED_TO_RESOLVED,
        ),
        WorkspaceEventType::Alert => kind(
            "AlertState",
            ["AlertStateTimeline", "alertId", "alertStateId"],
            "AlertStateChanged",
            CREATED_TO_RESOLVED,
        ),
        WorkspaceEventType::AlertEpisode => kind(
            "AlertState",
            [
                "AlertEpisodeStateTimeline",
                "alertEpisodeId",
                "alertStateId",
            ],
            "EpisodeStateChanged",
            CREATED_TO_RESOLVED,
        ),
        WorkspaceEventType::ScheduledMaintenance => kind(
            "ScheduledMaintenanceState",
            [
                "ScheduledMaintenanceStateTimeline",
                "scheduledMaintenanceId",
                "scheduledMaintenanceStateId",
            ],
            "ScheduledMaintenanceStateChanged",
            [
                "isScheduledState",
                "isOngoingState",
                "isEndedState",
                "isResolvedState",
            ],
        ),
        _ => None,
    }
}

/// Where a kind of record keeps its states: their table, its state timeline, and there the columns
/// of the record and of its state. None for a record without states.
pub fn state_tables(record: WorkspaceEventType) -> Option<(&'static str, [&'static str; 3])> {
    kind_of(record).map(|kind| (kind.table, kind.timeline))
}

/// What a state means for the records in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateMeaning {
    /// Its name.
    pub name: String,
    /// Its color.
    pub color: Option<String>,
    /// How far along a record in it is.
    pub stage: StateStage,
    /// Whether a record in it is resolved, or complete.
    pub is_complete: bool,
    /// Whether it is the last of its project's states.
    pub is_last: bool,
}

/// The states of a project's records of one kind.
#[derive(Debug, Clone, Default)]
pub struct RecordStates {
    is_maintenance: bool,
    flags: [&'static str; 4],
    states: Vec<PgRow>,
}

fn order_of(state: &PgRow) -> Option<i64> {
    state.get("order").and_then(Value::as_i64)
}

fn is_flagged(state: &PgRow, flag: &str) -> bool {
    state.get(flag) == Some(&json!(true))
}

impl RecordStates {
    /// The states records of `record`'s kind can be in, in its project.
    pub async fn read(service: &PgService, record: &WorkspaceRecord) -> Result<Self, DbError> {
        let Some((kind, table)) = kind_of(record.event_type).and_then(|kind| {
            let table = find_table(kind.table)?;
            Some((kind, table))
        }) else {
            return Ok(Self::default());
        };
        let mut select = columns(&["_id", "name", "color", "order"]);
        for flag in kind.flags {
            select.insert(flag.to_string(), json!(true));
        }
        let found = service
            .find_by(
                table,
                Map::from_iter([("projectId".to_string(), json!(record.project_id))]),
                Some(&select),
                Some(&Map::from_iter([("order".to_string(), json!("ASC"))])),
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(Self {
            is_maintenance: record.event_type == WorkspaceEventType::ScheduledMaintenance,
            flags: kind.flags,
            states: found.rows,
        })
    }

    /// Whether `state` is the one flagged `flag`, or the project's own placed at or after it.
    fn reaches(&self, state: &PgRow, flag: &str) -> bool {
        let first = self
            .states
            .iter()
            .filter(|state| is_flagged(state, flag))
            .filter_map(order_of)
            .min();
        is_flagged(state, flag)
            || matches!((order_of(state), first), (Some(order), Some(first)) if order >= first)
    }

    fn state(&self, id: &str) -> Option<&PgRow> {
        let is_it =
            |state: &&PgRow| text_of(state, "_id").is_some_and(|of| of.eq_ignore_ascii_case(id));
        self.states.iter().find(is_it)
    }

    /// Whether a record in the state `from` may be moved into `to`: into another state that is not
    /// placed before it. A record without a state may be moved into any.
    pub fn may_move(&self, from: Option<&str>, to: &str) -> bool {
        let order = |id| self.state(id).and_then(order_of);
        from.is_none_or(|from| {
            !from.eq_ignore_ascii_case(to)
                && !matches!((order(from), order(to)), (Some(from), Some(to)) if to <= from)
        })
    }

    /// What the state `id` means; none for one the project does not have.
    pub fn get(&self, id: &str) -> Option<StateMeaning> {
        let state = self.state(id)?;
        let [first, under_way, over, complete] = self.flags;
        let is_complete = self.reaches(state, complete);
        let is_under_way = self.reaches(state, under_way);
        let stage = if is_complete {
            StateStage::Over
        } else if self.is_maintenance && self.reaches(state, over) {
            StateStage::Other
        } else if is_under_way {
            StateStage::UnderWay {
                is_maintenance: self.is_maintenance,
            }
        } else if self.is_maintenance {
            StateStage::NotStarted
        } else if is_flagged(state, first) {
            StateStage::Created
        } else {
            StateStage::Other
        };
        Some(StateMeaning {
            name: text_of(state, "name").unwrap_or_default().to_string(),
            color: color_of(state).map(str::to_string),
            stage,
            is_complete,
            is_last: self
                .states
                .last()
                .is_some_and(|last| text_of(last, "_id") == text_of(state, "_id")),
        })
    }
}

/// A record that moved into a state, or got one added to its history.
#[derive(Debug, Clone)]
pub struct StateChange<'a> {
    /// The record.
    pub record: WorkspaceRecord,
    /// The state it moved into.
    pub state_id: &'a str,
    /// The state it was in before; none for the first one it is in.
    pub state_before_id: Option<&'a str>,
    /// From when to when it was in it, where that was over already as the state was added to its
    /// history.
    pub was_over: Option<[DateTime<Utc>; 2]>,
    /// Whether it is in the state now, not only in its history.
    pub is_current: bool,
    /// Why, as its timeline says.
    pub root_cause: Option<&'a str>,
    /// Who moved it, as its timeline says; whoever `props` are for none.
    pub user_id: Option<&'a str>,
    /// Who made the write.
    pub props: &'a InteractionProps,
    /// For an episode, how many of its records moved with it.
    pub members_moved: usize,
}

/// What a state change is told as: its entry, and the message a record's channels get before they
/// are archived. A job posts it when its writer may not wait for a workspace (`StateChangePost`).
#[derive(Debug, Clone, PartialEq)]
pub struct StateChangePost {
    markdown: String,
    more_information: Option<String>,
    color: Option<String>,
    user_id: Option<String>,
    api_key: FeedApiKeyActor,
    posted_at: DateTime<Utc>,
    is_posted: bool,
    update_kinds: Vec<WorkspaceUpdateKind>,
    archive_message: Option<String>,
}

impl StateChangePost {
    /// The updates it is posted as; none when no channel hears of it.
    pub fn posted_as(&self) -> Option<Vec<WorkspaceUpdateKind>> {
        self.is_posted.then(|| self.update_kinds.clone())
    }

    /// The entry alone: the record's channels are told, and archived, some other way.
    #[must_use]
    pub fn for_its_feed_alone(mut self) -> Self {
        self.is_posted = false;
        self.archive_message = None;
        self
    }

    /// As its job keeps it.
    pub fn to_json(&self) -> Value {
        let mut json = json!({
            "feedInfoInMarkdown": self.markdown,
            "postedAt": self.posted_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "sendWorkspaceNotification": self.is_posted,
            "updateKinds": self
                .update_kinds
                .iter()
                .map(|kind| kind.as_str())
                .collect::<Vec<_>>(),
        });
        for (key, text) in [
            ("moreInformationInMarkdown", &self.more_information),
            ("displayColor", &self.color),
            ("userId", &self.user_id),
            ("archiveMessageInMarkdown", &self.archive_message),
        ] {
            if let Some(text) = text {
                json[key] = json!(text);
            }
        }
        if let Some(api_key_id) = &self.api_key.api_key_id {
            json["apiKeyActor"] = json!({
                "apiKeyId": api_key_id,
                "apiKeyName": self.api_key.api_key_name,
            });
        }
        json
    }

    /// Reads it back; none when it does not say what to post.
    pub fn from_json(json: &Value) -> Option<Self> {
        let text = |json: &Value, key: &str| {
            json.get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let api_key = json.get("apiKeyActor");
        Some(Self {
            markdown: text(json, "feedInfoInMarkdown")?,
            more_information: text(json, "moreInformationInMarkdown"),
            color: text(json, "displayColor"),
            user_id: text(json, "userId"),
            api_key: api_key
                .and_then(|key| text(key, "apiKeyId"))
                .map(|id| {
                    let name = api_key.and_then(|key| text(key, "apiKeyName"));
                    FeedApiKeyActor::new(&id, name.as_deref())
                })
                .unwrap_or_default(),
            posted_at: text(json, "postedAt")
                .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
                .map_or_else(Utc::now, |at| at.with_timezone(&Utc)),
            is_posted: json.get("sendWorkspaceNotification") == Some(&json!(true)),
            update_kinds: json
                .get("updateKinds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|kind| WorkspaceUpdateKind::from_value(kind.as_str()?))
                .collect(),
            archive_message: text(json, "archiveMessageInMarkdown"),
        })
    }
}

impl RecordFeeds {
    /// Writes in a record's feed that it moved into another state, and tells its channels. The
    /// record's first state is written alone: its Created message says it.
    pub async fn tell_state_changed(&self, service: &PgService, change: StateChange<'_>) {
        if let Some(post) = self.state_change_post(service, &change).await {
            self.post_state_change(service, &change.record, post).await;
        }
        self.show_state(&change).await;
    }

    /// Does what follows the first state of a record whose create goes on after its server
    /// stopped, as `by`, unless the record's feed tells of that state already, which is the last
    /// of it.
    ///
    /// # Errors
    ///
    /// When what is written so far cannot be read, or the rest cannot be written.
    pub async fn go_on_with_first_state(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        by: InteractionProps,
    ) -> Result<(), DbError> {
        let Some(kind) = kind_of(record.event_type) else {
            return Ok(());
        };
        let [timeline, record_column, state_column] = kind.timeline;
        let Some(timeline) = find_table(timeline) else {
            return Ok(());
        };
        let states = service
            .find_by(
                timeline,
                Map::from_iter([(record_column.to_string(), json!(record.id))]),
                Some(&columns(&["_id", state_column])),
                Some(&Map::from_iter([("createdAt".to_string(), json!("ASC"))])),
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let first = states.rows.first();
        let first = first.and_then(|row| Some((text_of(row, "_id")?, text_of(row, state_column)?)));
        let Some((id, state_id)) = first else {
            return Ok(());
        };
        let change = StateChange {
            record: record.clone(),
            state_id,
            state_before_id: None,
            was_over: None,
            is_current: true,
            root_cause: None,
            user_id: None,
            props: &by,
            members_moved: 0,
        };
        let Some(post) = self.try_state_change_post(service, &change).await? else {
            return Ok(());
        };
        let is_told = self.has_entry(service, record, kind.entry_type, |said| {
            said == post.markdown
        });
        if is_told.await? {
            return Ok(());
        }
        let id = Uuid::parse_str(id).map_err(|error| DbError::Database(error.to_string()))?;
        let create_by = CreateBy::new(PgRow::new(), by);
        service
            .go_on_with_create(timeline, id, create_by, Value::Null)
            .await?;
        Ok(())
    }

    /// Whether a record's feed tells of `change` in an entry written since `since`. The records an
    /// episode took along, which its entry counts, are not compared.
    pub async fn is_told_of(
        &self,
        service: &PgService,
        change: &StateChange<'_>,
        since: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let alone = StateChange {
            members_moved: 0,
            ..change.clone()
        };
        let kind = kind_of(change.record.event_type);
        let post = self.try_state_change_post(service, &alone).await?;
        let (Some(kind), Some(post)) = (kind, post) else {
            return Ok(false);
        };
        let is_told = |said: &str| said.starts_with(&post.markdown);
        self.has_entry_since(service, &change.record, kind.entry_type, since, is_told)
            .await
    }

    /// Draws a record's Created card and its channels' topic again, in the background, once it is
    /// in another state.
    pub async fn show_state(&self, change: &StateChange<'_>) {
        if change.is_current && change.state_before_id.is_some() {
            self.workspace_messaging
                .refresh_announcement_card(&change.record)
                .await;
            self.workspace_messaging
                .refresh_channel_topic(&change.record)
                .await;
        }
    }

    /// What a state change is told as, for [`Self::post_state_change`]; none when the record, or
    /// the state, cannot be read.
    pub async fn state_change_post(
        &self,
        service: &PgService,
        change: &StateChange<'_>,
    ) -> Option<StateChangePost> {
        self.try_state_change_post(service, change)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(
                    record_id = %change.record.id,
                    event_type = change.record.event_type.as_str(),
                    error = %error,
                    "that a record moved into another state could not be written in its feed"
                );
                None
            })
    }

    /// [`Self::state_change_post`] for a caller that tries again when they cannot be read.
    pub async fn try_state_change_post(
        &self,
        service: &PgService,
        change: &StateChange<'_>,
    ) -> Result<Option<StateChangePost>, DbError> {
        let record = &change.record;
        let states = RecordStates::read(service, record).await?;
        let Some(state) = states.get(change.state_id) else {
            return Ok(None);
        };
        let name = self.name(service, record).await?;
        let linked = name.markdown();
        let is_maintenance = record.event_type == WorkspaceEventType::ScheduledMaintenance;
        let member = match record.event_type {
            WorkspaceEventType::IncidentEpisode => Some("incident"),
            WorkspaceEventType::AlertEpisode => Some("alert"),
            _ => None,
        };
        let markdown = match (change.was_over, member) {
            (Some(held), _) => state_added_to_history(&linked, &state.name, held).into_string(),
            // An episode is named, not linked, beside the records it took along.
            (None, Some(noun)) => {
                let episode = format!("Episode {}", name.number);
                let episode = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&episode)]);
                let moved = members_moved(change.members_moved, noun, &state.name);
                format!(
                    "{}{moved}",
                    state_changed(state.stage, &episode, &state.name)
                )
            }
            (None, None) => state_changed(state.stage, &linked, &state.name).into_string(),
        };
        let was_complete = change
            .state_before_id
            .and_then(|before| states.get(before))
            .is_some_and(|state| state.is_complete);
        let is_history = change.was_over.is_some();
        let resolves_or_reopens = !is_history && state.is_complete != was_complete;
        let update_kind = if !is_maintenance && resolves_or_reopens {
            WorkspaceUpdateKind::ResolvedAndReopened
        } else {
            WorkspaceUpdateKind::StateChanges
        };
        // An episode may be opened again and go on, so its channels go as it is resolved; the
        // others' in the last state of all.
        let is_over = match member {
            Some(_) => change.is_current && state.is_complete,
            None => !is_history && state.is_last,
        };
        let archive_message = is_over.then(|| {
            if is_maintenance {
                archiving(&name.labelled("Maintenance Event"), true)
            } else {
                archiving(&linked, false)
            }
        });
        Ok(Some(StateChangePost {
            markdown,
            more_information: cause(change.root_cause),
            color: state.color,
            user_id: change
                .user_id
                .filter(|user_id| !user_id.is_empty())
                .or(change.props.user_id.as_deref())
                .filter(|user_id| !user_id.is_empty())
                .map(str::to_string),
            api_key: FeedApiKeyActor::from_props(change.props),
            posted_at: Utc::now(),
            is_posted: is_history || change.state_before_id.is_some(),
            update_kinds: vec![update_kind],
            archive_message,
        }))
    }

    /// Writes a state change in its record's feed, posts it in the record's channels, and archives
    /// those the record's rules archive once it is over.
    pub async fn post_state_change(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        post: StateChangePost,
    ) -> bool {
        let Some(kind) = kind_of(record.event_type) else {
            return false;
        };
        let mut entry = RecordEntry::new(kind.entry_type, post.markdown)
            .more_information(post.more_information)
            .made_by_actor(post.user_id, post.api_key)
            .at(post.posted_at);
        if let Some(color) = post.color {
            entry = entry.color(color);
        }
        if post.is_posted {
            entry = entry.posted_with_author();
            if !post.update_kinds.is_empty() {
                entry = entry.as_updates(post.update_kinds);
            }
        }
        let is_written = self.write(service, record, entry).await;
        if let Some(said) = post.archive_message {
            let (messaging, record) = (Arc::clone(&self.workspace_messaging), record.clone());
            in_background(async move {
                messaging.archive_record_channels(&record, &said).await;
            })
            .await;
        }
        is_written
    }
}

/// Runs `work` without keeping the write waiting; before it answers, where there is no runtime to
/// run it on.
pub async fn in_background(work: impl std::future::Future<Output = ()> + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => drop(ou_runtime::requests::spawn_on(&runtime, work)),
        Err(_) => work.await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states(is_maintenance: bool, states: Value) -> RecordStates {
        let kind = if is_maintenance {
            WorkspaceEventType::ScheduledMaintenance
        } else {
            WorkspaceEventType::Incident
        };
        RecordStates {
            is_maintenance,
            flags: kind_of(kind).map(|kind| kind.flags).unwrap_or_default(),
            states: states
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|state| state.as_object().cloned())
                .collect(),
        }
    }

    fn stages(of: &RecordStates) -> Vec<(String, &'static str, bool, bool)> {
        of.states
            .iter()
            .filter_map(|state| of.get(text_of(state, "_id")?))
            .map(|state| {
                (
                    state.name.clone(),
                    state.stage.emoji(),
                    state.is_complete,
                    state.is_last,
                )
            })
            .collect()
    }

    #[test]
    fn a_record_is_moved_on_and_never_back() {
        let states = states(
            false,
            json!([
                { "_id": "a", "name": "Identified", "order": 1 },
                { "_id": "b", "name": "Acknowledged", "order": 2 },
                { "_id": "c", "name": "Twin", "order": 2 },
                { "_id": "d", "name": "Unplaced", "order": null },
            ]),
        );
        let later = |from: Option<&str>| {
            let ids = ["a", "b", "c", "d"].into_iter();
            ids.filter(|to| states.may_move(from, to))
                .collect::<String>()
        };
        assert_eq!(later(None), "abcd");
        assert_eq!(later(Some("A")), "bcd");
        assert_eq!(later(Some("b")), "d");
        assert_eq!(later(Some("d")), "abc");
        // One the project no longer has says nothing of its place.
        assert_eq!(later(Some("gone")), "abcd");
    }

    #[test]
    fn a_state_of_the_project_s_own_counts_as_the_built_in_one_before_it() {
        let incident = states(
            false,
            json!([
                { "_id": "1", "name": "Identified", "order": 1, "isCreatedState": true },
                { "_id": "2", "name": "Triaged", "order": 2 },
                { "_id": "3", "name": "Acknowledged", "order": 3, "isAcknowledgedState": true },
                { "_id": "4", "name": "Monitoring", "order": 4 },
                { "_id": "5", "name": "Resolved", "order": 5, "isResolvedState": true },
                { "_id": "6", "name": "Reviewed", "order": 6 },
            ]),
        );
        let of = |name: &str, emoji, complete, last| (name.to_string(), emoji, complete, last);
        assert_eq!(
            stages(&incident),
            [
                of("Identified", "🔴", false, false),
                of("Triaged", "➡️", false, false),
                of("Acknowledged", "👀", false, false),
                of("Monitoring", "👀", false, false),
                of("Resolved", "✅", true, false),
                of("Reviewed", "✅", true, true),
            ]
        );
        assert_eq!(incident.get("7"), None);
    }

    #[test]
    fn a_state_change_waits_in_a_job_as_it_is_posted() {
        let post = StateChangePost {
            markdown: "✅ Changed".to_string(),
            more_information: None,
            color: Some("#22c55e".to_string()),
            user_id: None,
            api_key: FeedApiKeyActor::new("k", Some("CI")),
            posted_at: DateTime::UNIX_EPOCH,
            is_posted: true,
            update_kinds: vec![WorkspaceUpdateKind::ResolvedAndReopened],
            archive_message: Some("Bye".to_string()),
        };
        assert_eq!(StateChangePost::from_json(&post.to_json()), Some(post));
        assert_eq!(
            StateChangePost::from_json(&json!({ "postedAt": "x" })),
            None
        );
    }

    #[test]
    fn a_maintenance_event_is_over_once_it_is_complete() {
        let maintenance = states(
            true,
            json!([
                { "_id": "1", "name": "Scheduled", "order": 1, "isScheduledState": true },
                { "_id": "2", "name": "Ongoing", "order": 2, "isOngoingState": true },
                { "_id": "3", "name": "Ended", "order": 3, "isEndedState": true },
                { "_id": "4", "name": "Completed", "order": 4, "isResolvedState": true,
                  "color": { "_type": "Color", "value": "#22c55e" } },
            ]),
        );
        let of = |name: &str, emoji, complete, last| (name.to_string(), emoji, complete, last);
        assert_eq!(
            stages(&maintenance),
            [
                of("Scheduled", "🕒", false, false),
                of("Ongoing", "⏳", false, false),
                of("Ended", "➡️", false, false),
                of("Completed", "✅", true, true),
            ]
        );
        assert_eq!(
            maintenance
                .get("4")
                .and_then(|state| state.color)
                .as_deref(),
            Some("#22c55e")
        );
    }
}
