//! An entry on an incident's feed (Node's `IncidentFeedService.createIncidentFeedItem` and
//! `postIncidentFeedItem`, `Common/Server/Services/IncidentFeedService.ts`): written as
//! OneUptime on the incident's timeline, by whoever made the change it tells of - a person,
//! else the project API key the change was made with.
//!
//! An entry is a side effect of what happened: one that can't be written is logged, and the
//! change it tells of goes on - unless its writer asks to hear of it
//! ([`IncidentFeedItem::throw_if_not_written`]), to write it again on a later run.
//!
//! Not yet ported, both the workspace engine's (`ou-notifications`): the entry's post to the
//! incident's Slack, Microsoft Teams and Mattermost channels (`workspaceNotification`), and the
//! redraw of the incident's Created card after an entry about who is on it
//! (`WorkspaceRecordAnnouncementCard`).

use crate::feed::{try_create_feed_item, FeedItem, FeedTable};
use crate::js;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};

/// An incident's feed (`IncidentFeed`).
pub const INCIDENT_FEED: FeedTable = FeedTable {
    table: "IncidentFeed",
    record_column: "incidentId",
    event_type_column: "incidentFeedEventType",
};

/// What a key with no name is called (`UNNAMED_API_KEY_NAME`).
pub const UNNAMED_API_KEY_NAME: &str = "API key";

/// The most of a key's name an entry keeps (`ColumnLength.ShortText`).
const KEY_NAME_LENGTH: usize = 100;

/// What an incident feed entry is (Node's `IncidentFeedEventType`), as Node stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IncidentFeedEventType(&'static str);

impl IncidentFeedEventType {
    /// `PublicNote`.
    pub const PUBLIC_NOTE: Self = Self("PublicNote");
    /// `SubscriberNotificationSent`.
    pub const SUBSCRIBER_NOTIFICATION_SENT: Self = Self("SubscriberNotificationSent");
    /// `OwnerNotificationSent`.
    pub const OWNER_NOTIFICATION_SENT: Self = Self("OwnerNotificationSent");
    /// `OwnerUserAdded`.
    pub const OWNER_USER_ADDED: Self = Self("OwnerUserAdded");
    /// `OwnerTeamAdded`.
    pub const OWNER_TEAM_ADDED: Self = Self("OwnerTeamAdded");
    /// `IncidentCreated`.
    pub const INCIDENT_CREATED: Self = Self("IncidentCreated");
    /// `IncidentStateChanged`.
    pub const INCIDENT_STATE_CHANGED: Self = Self("IncidentStateChanged");
    /// `PrivateNote`.
    pub const PRIVATE_NOTE: Self = Self("PrivateNote");
    /// `IncidentUpdated`.
    pub const INCIDENT_UPDATED: Self = Self("IncidentUpdated");
    /// `RootCause`.
    pub const ROOT_CAUSE: Self = Self("RootCause");
    /// `RemediationNotes`.
    pub const REMEDIATION_NOTES: Self = Self("RemediationNotes");
    /// `PostmortemNote`.
    pub const POSTMORTEM_NOTE: Self = Self("PostmortemNote");
    /// `OwnerUserRemoved`.
    pub const OWNER_USER_REMOVED: Self = Self("OwnerUserRemoved");
    /// `OwnerTeamRemoved`.
    pub const OWNER_TEAM_REMOVED: Self = Self("OwnerTeamRemoved");
    /// `OnCallPolicy`.
    pub const ON_CALL_POLICY: Self = Self("OnCallPolicy");
    /// `OnCallNotification`.
    pub const ON_CALL_NOTIFICATION: Self = Self("OnCallNotification");
    /// `IncidentMemberAdded`.
    pub const INCIDENT_MEMBER_ADDED: Self = Self("IncidentMemberAdded");
    /// `IncidentMemberRemoved`.
    pub const INCIDENT_MEMBER_REMOVED: Self = Self("IncidentMemberRemoved");
    /// `AlertLinked`.
    pub const ALERT_LINKED: Self = Self("AlertLinked");
    /// `AlertUnlinked`.
    pub const ALERT_UNLINKED: Self = Self("AlertUnlinked");
    /// `LabelRuleExecuted`.
    pub const LABEL_RULE_EXECUTED: Self = Self("LabelRuleExecuted");
    /// `OwnerRuleExecuted`.
    pub const OWNER_RULE_EXECUTED: Self = Self("OwnerRuleExecuted");
    /// `PrivacyRuleExecuted`.
    pub const PRIVACY_RULE_EXECUTED: Self = Self("PrivacyRuleExecuted");
    /// `OnCallRuleExecuted`.
    pub const ON_CALL_RULE_EXECUTED: Self = Self("OnCallRuleExecuted");
    /// `EpisodeNotOpened`: a grouping rule matched the incident but could not open an episode
    /// for it, and why.
    pub const EPISODE_NOT_OPENED: Self = Self("EpisodeNotOpened");
    /// `AutoRemediation`.
    pub const AUTO_REMEDIATION: Self = Self("AutoRemediation");
    /// `VideoCallStarted`.
    pub const VIDEO_CALL_STARTED: Self = Self("VideoCallStarted");
    /// `VideoCallFailed`.
    pub const VIDEO_CALL_FAILED: Self = Self("VideoCallFailed");
    /// `VideoCallTranscriptAdded`.
    pub const VIDEO_CALL_TRANSCRIPT_ADDED: Self = Self("VideoCallTranscriptAdded");
    /// `VideoCallTranscriptRemoved`.
    pub const VIDEO_CALL_TRANSCRIPT_REMOVED: Self = Self("VideoCallTranscriptRemoved");
    /// `VideoCallSummary`: what OneUptime AI read in a call's transcript.
    pub const VIDEO_CALL_SUMMARY: Self = Self("VideoCallSummary");
    /// `ChannelMemberAdded`.
    pub const CHANNEL_MEMBER_ADDED: Self = Self("ChannelMemberAdded");
    /// `PublicNoteApproval`.
    pub const PUBLIC_NOTE_APPROVAL: Self = Self("PublicNoteApproval");

    /// The type as Node stores it.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// The project API key a change was made with, when no person made it (Node's
/// `FeedApiKeyActor`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FeedApiKeyActor {
    /// The key.
    pub api_key_id: Option<String>,
    /// Its name when the change was made.
    pub api_key_name: Option<String>,
}

impl FeedApiKeyActor {
    /// The key `api_key_id`, named `api_key_name`.
    pub fn new(api_key_id: &str, api_key_name: Option<&str>) -> Self {
        Self {
            api_key_id: Some(api_key_id.to_string()),
            api_key_name: api_key_name.map(str::to_string),
        }
    }

    /// Node's `FeedApiKeyActorUtil.fromProps`: the project API key a write was made with by
    /// no person, named as it was then - "API key" for one with no name - and kept to 100
    /// characters. Nobody for a person's write, or one made with no key.
    pub fn from_props(props: &InteractionProps) -> Self {
        let is_person = props.user_id.as_deref().is_some_and(|id| !id.is_empty());
        let key = props.api_key_id.as_deref().filter(|id| !id.is_empty());
        match (is_person, key) {
            (false, Some(api_key_id)) => {
                let name = js::trim(props.api_key_name.as_deref().unwrap_or_default());
                let name = if name.is_empty() {
                    UNNAMED_API_KEY_NAME
                } else {
                    name
                };
                Self::new(api_key_id, Some(js::slice(name, KEY_NAME_LENGTH)))
            }
            _ => Self::default(),
        }
    }
}

/// One entry for an incident's feed, as its writer hands it to `createIncidentFeedItem`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct IncidentFeedItem {
    /// Public severity history snapshots; never a private feed message.
    pub incident_severity_changed_from_name: Option<String>,
    pub incident_severity_changed_to_name: Option<String>,
    /// The incident.
    pub incident_id: String,
    /// Its project.
    pub project_id: String,
    /// What the entry is.
    pub event_type: IncidentFeedEventType,
    /// What it says.
    pub feed_info_in_markdown: String,
    /// What it says beside, folded away.
    pub more_information_in_markdown: Option<String>,
    /// Its colour: Blue500 when none.
    pub display_color: Option<String>,
    /// The person whose change it tells of.
    pub user_id: Option<String>,
    /// The project API key the change was made with, named when no person is.
    pub api_key_actor: Option<FeedApiKeyActor>,
    /// When it happened: now when none.
    pub posted_at: Option<DateTime<Utc>>,
    /// The OneUptime AI run it tells of.
    pub ai_run_id: Option<String>,
    /// The Slack or Microsoft Teams message it was saved from (`SavedChatMessageUtil.toJSON`).
    pub saved_from_chat_message: Option<Value>,
    /// Whether an entry that can't be written fails its writer, after it is logged.
    pub throw_if_not_written: bool,
}

impl IncidentFeedItem {
    /// An entry of `event_type` on `incident_id`'s feed, in `project_id`, saying
    /// `feed_info_in_markdown`.
    pub fn new(
        incident_id: &str,
        project_id: &str,
        event_type: IncidentFeedEventType,
        feed_info_in_markdown: impl Into<String>,
    ) -> Self {
        Self {
            incident_severity_changed_from_name: None,
            incident_severity_changed_to_name: None,
            incident_id: incident_id.to_string(),
            project_id: project_id.to_string(),
            event_type,
            feed_info_in_markdown: feed_info_in_markdown.into(),
            more_information_in_markdown: None,
            display_color: None,
            user_id: None,
            api_key_actor: None,
            posted_at: None,
            ai_run_id: None,
            saved_from_chat_message: None,
            throw_if_not_written: false,
        }
    }

    /// The entry, saying `markdown` beside, folded away.
    #[must_use]
    pub fn more_information(mut self, markdown: impl Into<String>) -> Self {
        self.more_information_in_markdown = Some(markdown.into());
        self
    }

    /// The entry, in `color` (a hex colour).
    #[must_use]
    pub fn display_color(mut self, color: impl Into<String>) -> Self {
        self.display_color = Some(color.into());
        self
    }

    /// The entry, by `user_id`.
    #[must_use]
    pub fn user(mut self, user_id: &str) -> Self {
        self.user_id = Some(user_id.to_string());
        self
    }

    /// The entry, naming `actor` as its author when it names no person.
    #[must_use]
    pub fn api_key(mut self, actor: FeedApiKeyActor) -> Self {
        self.api_key_actor = Some(actor);
        self
    }

    /// The entry, as of `at`.
    #[must_use]
    pub fn posted_at(mut self, at: DateTime<Utc>) -> Self {
        self.posted_at = Some(at);
        self
    }

    /// The entry, of OneUptime AI's run `ai_run_id`.
    #[must_use]
    pub fn ai_run(mut self, ai_run_id: &str) -> Self {
        self.ai_run_id = Some(ai_run_id.to_string());
        self
    }

    /// The entry, saved from the chat message `message` describes.
    #[must_use]
    pub fn saved_from_chat_message(mut self, message: Value) -> Self {
        self.saved_from_chat_message = Some(message);
        self
    }

    /// The entry, failing its writer when it can't be written.
    #[must_use]
    pub fn throw_if_not_written(mut self) -> Self {
        self.throw_if_not_written = true;
        self
    }
}

/// What writing an entry did (`IncidentFeedItemPosted`): the entry written. Not yet the
/// messages it went out as in the incident's channels, which are not posted yet.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct IncidentFeedItemPosted {
    /// The entry.
    pub feed_id: String,
}

/// Node's `IncidentFeedService.createIncidentFeedItem`: writes `item` as OneUptime. An entry
/// that can't be written is logged and fails nothing - unless it asks to
/// ([`IncidentFeedItem::throw_if_not_written`]), when the refusal or the failure is
/// returned.
pub async fn create_incident_feed_item(
    service: &PgService,
    item: IncidentFeedItem,
) -> Result<(), DbError> {
    write(service, item).await.map(drop)
}

/// Node's `IncidentFeedService.postIncidentFeedItem`: as [`create_incident_feed_item`], never
/// failing, saying what it wrote: none when the entry could not be written.
pub async fn post_incident_feed_item(
    service: &PgService,
    mut item: IncidentFeedItem,
) -> Option<IncidentFeedItemPosted> {
    item.throw_if_not_written = false;
    write(service, item).await.ok().flatten()
}

async fn write(
    service: &PgService,
    item: IncidentFeedItem,
) -> Result<Option<IncidentFeedItemPosted>, DbError> {
    let throws = item.throw_if_not_written;
    let incident_id = item.incident_id.clone();
    let error = match try_write(service, item).await {
        // The entry, when it has an id.
        Ok(created) => {
            let feed_id = created.get("_id").and_then(Value::as_str);
            return Ok(feed_id.map(|id| IncidentFeedItemPosted {
                feed_id: id.to_string(),
            }));
        }
        Err(error) => error,
    };
    tracing::error!("Error in creating incident feed (incident {incident_id}): {error}");
    if throws {
        Err(error)
    } else {
        Ok(None)
    }
}

/// The entry, checked as Node checks it and written.
async fn try_write(service: &PgService, item: IncidentFeedItem) -> Result<PgRow, DbError> {
    let refusal = [
        (&item.incident_id, "Incident ID is required"),
        (&item.feed_info_in_markdown, "Log in markdown is required"),
        (&item.project_id, "Project ID is required"),
    ]
    .into_iter()
    .find_map(|(value, refusal)| value.is_empty().then_some(refusal));
    if let Some(refusal) = refusal {
        return Err(DbError::BadData(refusal.to_string()));
    }
    let mut extra = Map::new();
    if let Some(name) = item.incident_severity_changed_from_name {
        extra.insert("incidentSeverityChangedFromName".to_string(), json!(name));
    }
    if let Some(name) = item.incident_severity_changed_to_name {
        extra.insert("incidentSeverityChangedToName".to_string(), json!(name));
    }
    if let Some(ai_run_id) = item.ai_run_id.filter(|id| !id.is_empty()) {
        extra.insert("aiRunId".to_string(), json!(ai_run_id));
    }
    let user_id = item.user_id.filter(|id| !id.is_empty());
    let key = item
        .api_key_actor
        .filter(|_| user_id.is_none())
        .and_then(|actor| {
            Some((
                actor.api_key_id.filter(|id| !id.is_empty())?,
                actor.api_key_name,
            ))
        });
    if let Some((api_key_id, api_key_name)) = key {
        let name = api_key_name.filter(|name| !name.is_empty());
        extra.insert("apiKeyId".to_string(), json!(api_key_id));
        extra.insert(
            "apiKeyName".to_string(),
            json!(name.as_deref().unwrap_or(UNNAMED_API_KEY_NAME)),
        );
    }
    if let Some(message) = item.saved_from_chat_message {
        extra.insert("savedFromChatMessage".to_string(), message);
    }
    let feed_item = FeedItem {
        record_id: item.incident_id,
        project_id: item.project_id,
        event_type: item.event_type.as_str().to_string(),
        feed_info_in_markdown: item.feed_info_in_markdown,
        more_information_in_markdown: item.more_information_in_markdown,
        display_color: item.display_color,
        user_id,
        posted_at: item
            .posted_at
            .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        extra,
    };
    try_create_feed_item(service, INCIDENT_FEED, feed_item).await
}
