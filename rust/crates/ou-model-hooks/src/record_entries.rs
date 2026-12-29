//! An entry of a record's feed, and what the record's Slack, Microsoft Teams, Mattermost and Matrix
//! channels hear of it (Node's `IncidentFeedService.createIncidentFeedItem` and its like): the row is
//! written as OneUptime, then the entry is posted wherever the record's rules want the update it
//! is, opening with who made the change, and the record's Created card is drawn again where the
//! entry changes what it shows (`WorkspaceCreatedCardEvents`).
//!
//! An entry is a side effect of what happened: neither writing nor posting one ever fails the
//! write it tells of.

use crate::alert_episode_feed::ALERT_EPISODE_FEED;
use crate::alert_feed::ALERT_FEED;
use crate::feed::{
    find_by_id, has_feed_item, labelled_markdown_link, record_markdown_link, text_of,
    try_create_feed_item, try_create_feed_item_as, FeedItem, FeedTable, ON_CALL_DUTY_POLICY_FEED,
    SCHEDULED_MAINTENANCE_FEED,
};
use crate::feed_posts::{entry_message, EntryAuthor};
use crate::incident_episode_feed::INCIDENT_EPISODE_FEED;
use crate::incident_feed::{FeedApiKeyActor, INCIDENT_FEED, UNNAMED_API_KEY_NAME};
use crate::monitor_owner_feeds::MONITOR_FEED;
use crate::DashboardUrl;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::heap_future::boxed;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, LessDescription, PlaybookApproval, WorkspaceChannelNameSource,
    WorkspaceChannelToSkip, WorkspaceChannelsCreated, WorkspaceEventType, WorkspaceInviteReason,
    WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_markdown::MarkdownText;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// How a kind of record is named, and where its feed is.
struct Kind {
    /// What an entry calls one: "Incident".
    label: &'static str,
    /// Its page in the Dashboard, before its id.
    page: &'static str,
    /// The column of its number, with its prefix in `<column>WithPrefix`; its name for none.
    number: Option<&'static str>,
    feed: FeedTable,
}

fn kind_of(record: WorkspaceEventType) -> Option<Kind> {
    let kind = |label, page, number, feed| {
        Some(Kind {
            label,
            page,
            number,
            feed,
        })
    };
    match record {
        WorkspaceEventType::Incident => kind(
            "Incident",
            "incidents",
            Some("incidentNumber"),
            INCIDENT_FEED,
        ),
        WorkspaceEventType::Alert => kind("Alert", "alerts", Some("alertNumber"), ALERT_FEED),
        WorkspaceEventType::IncidentEpisode => kind(
            "Episode",
            "incidents/episodes",
            Some("episodeNumber"),
            INCIDENT_EPISODE_FEED,
        ),
        WorkspaceEventType::AlertEpisode => kind(
            "Episode",
            "alerts/episodes",
            Some("episodeNumber"),
            ALERT_EPISODE_FEED,
        ),
        WorkspaceEventType::ScheduledMaintenance => kind(
            "Scheduled Maintenance",
            "scheduled-maintenance-events",
            Some("scheduledMaintenanceNumber"),
            SCHEDULED_MAINTENANCE_FEED,
        ),
        WorkspaceEventType::Monitor => kind("Monitor", "monitors", None, MONITOR_FEED),
        WorkspaceEventType::OnCallDutyPolicy => kind(
            "On-Call Policy",
            "on-call-duty/policies",
            None,
            ON_CALL_DUTY_POLICY_FEED,
        ),
        WorkspaceEventType::SecurityCase
        | WorkspaceEventType::SecurityHunt
        | WorkspaceEventType::ServiceLevelObjective => None,
    }
}

/// The feed of a kind of record; none for a kind that has none.
pub(crate) fn feed_of(record: WorkspaceEventType) -> Option<FeedTable> {
    kind_of(record).map(|kind| kind.feed)
}

/// A record's page in the Dashboard.
pub(crate) fn page_of(dashboard: &DashboardUrl, record: &WorkspaceRecord) -> String {
    let page = kind_of(record.event_type).map_or("", |kind| kind.page);
    dashboard.add_route(&format!("/{}/{page}/{}", record.project_id, record.id))
}

/// A record as an entry names it: "Incident INC-7", and its page in the Dashboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordName {
    label: &'static str,
    /// Its number with its prefix, else "#7"; its name, for a kind with no numbers. Empty for a
    /// record that is gone.
    pub number: String,
    /// Its page.
    pub link: String,
}

impl RecordName {
    /// A record of the kind `label` names, called `number`, whose page is `link`.
    #[cfg(test)]
    pub(crate) fn new(label: &'static str, number: &str, link: &str) -> Self {
        Self {
            label,
            number: number.to_string(),
            link: link.to_string(),
        }
    }

    /// `[Incident INC-7](https://oneuptime.example.com/dashboard/…)`.
    pub fn markdown(&self) -> MarkdownText {
        self.labelled(self.label)
    }

    /// [`Self::markdown`], calling the record `label`.
    pub fn labelled(&self, label: &'static str) -> MarkdownText {
        if self.number.is_empty() {
            labelled_markdown_link(label, &self.link)
        } else {
            record_markdown_link(label, &self.number, &self.link)
        }
    }
}

/// How an entry goes out to its record's channels.
#[derive(Debug, Clone, Default, PartialEq)]
struct Post {
    leads_with_author: bool,
    update_kinds: Option<Vec<WorkspaceUpdateKind>>,
    created_card_facts: Vec<String>,
    except_channel: Option<WorkspaceChannelToSkip>,
    /// What the message carries under its words: a row of buttons (`appendMessageBlocks`).
    blocks: Vec<WorkspaceMessageBlocks>,
    /// What a phone or a desktop shows of the message, when that is not its first words
    /// (`notificationText`).
    notification_text: Option<String>,
    /// What it says where the rules ask for less of the record's description, if it says that.
    less_description: Option<LessDescription>,
}

/// An entry of a record's feed.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordEntry {
    id: Option<Uuid>,
    event_type: &'static str,
    markdown: String,
    more_information: Option<String>,
    display_color: Option<String>,
    user_id: Option<String>,
    api_key: FeedApiKeyActor,
    posted_at: Option<DateTime<Utc>>,
    saved_from_chat_message: Option<Value>,
    ai_run_id: Option<String>,
    post: Option<Post>,
}

impl RecordEntry {
    /// An entry of `event_type` saying `markdown`, which no channel hears of.
    pub fn new(event_type: &'static str, markdown: impl Into<String>) -> Self {
        Self {
            id: None,
            event_type,
            markdown: markdown.into(),
            more_information: None,
            display_color: None,
            user_id: None,
            api_key: FeedApiKeyActor::default(),
            posted_at: None,
            saved_from_chat_message: None,
            ai_run_id: None,
            post: None,
        }
    }

    /// In a color of the feed, as a hex color.
    #[must_use]
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.display_color = Some(color.into());
        self
    }

    /// Saying `markdown` beside, folded away.
    #[must_use]
    pub fn more_information(mut self, markdown: Option<String>) -> Self {
        self.more_information = markdown.filter(|markdown| !markdown.is_empty());
        self
    }

    /// Of a change `user_id` made, else whoever `props` are: a person, or an API key.
    #[must_use]
    pub fn made_by(self, user_id: Option<&str>, props: &InteractionProps) -> Self {
        let user_id = user_id
            .filter(|user_id| !user_id.is_empty())
            .or(props.user_id.as_deref())
            .filter(|user_id| !user_id.is_empty());
        self.made_by_actor(
            user_id.map(str::to_string),
            FeedApiKeyActor::from_props(props),
        )
    }

    /// Of a change made by a person, or by `api_key` when no person is named.
    #[must_use]
    pub fn made_by_actor(mut self, user_id: Option<String>, api_key: FeedApiKeyActor) -> Self {
        self.user_id = user_id.filter(|id| !id.is_empty());
        self.api_key = api_key;
        self
    }

    /// Of a change made by `user_id` (ignored when empty).
    #[must_use]
    pub fn by_user(mut self, user_id: &str) -> Self {
        self.user_id = (!user_id.is_empty()).then(|| user_id.to_string());
        self
    }

    /// Of what happened `at`.
    #[must_use]
    pub fn at(mut self, at: DateTime<Utc>) -> Self {
        self.posted_at = Some(at);
        self
    }

    /// Written as the row `id` of its feed: where an earlier try has written that row, the entry
    /// is only posted.
    #[must_use]
    pub(crate) fn with_id(mut self, id: Uuid) -> Self {
        self.id = Some(id);
        self
    }

    /// Of a note saved from the chat message `message` describes.
    #[must_use]
    pub fn saved_from(mut self, message: Value) -> Self {
        self.saved_from_chat_message = Some(message);
        self
    }

    /// Of OneUptime AI's run `ai_run_id`.
    #[must_use]
    pub fn of_ai_run(mut self, ai_run_id: &str) -> Self {
        self.ai_run_id = Some(ai_run_id.to_string());
        self
    }

    /// Posted in the record's channels, where the rules want the update its type says it is.
    #[must_use]
    pub fn posted(mut self) -> Self {
        self.post.get_or_insert_default();
        self
    }

    /// Posted as [`Self::posted`], opening with who made the change: "Ana changed …"
    /// (`leadWithAuthor`).
    #[must_use]
    pub fn posted_with_author(mut self) -> Self {
        self.post.get_or_insert_default().leads_with_author = true;
        self
    }

    /// Posted as the updates `kinds`, whatever its type.
    #[must_use]
    pub fn as_updates(mut self, kinds: Vec<WorkspaceUpdateKind>) -> Self {
        self.post.get_or_insert_default().update_kinds = Some(kinds);
        self
    }

    /// Saying nothing new in a channel whose Created card shows `facts`, while it waits for that
    /// card.
    #[must_use]
    pub fn shown_on_card_as(mut self, facts: Vec<String>) -> Self {
        self.post.get_or_insert_default().created_card_facts = facts;
        self
    }

    /// Posted everywhere but in `channel`, which knows.
    #[must_use]
    pub fn except_in(mut self, channel: Option<WorkspaceChannelToSkip>) -> Self {
        self.post.get_or_insert_default().except_channel = channel;
        self
    }

    /// Posted with `blocks` under its words, such as a call's Join button
    /// (`appendMessageBlocks`).
    #[must_use]
    pub fn with_blocks(mut self, blocks: Vec<WorkspaceMessageBlocks>) -> Self {
        self.post.get_or_insert_default().blocks = blocks;
        self
    }

    /// Posted with `text` as what a phone or a desktop shows of the message, in place of its first
    /// words (`notificationText`).
    #[must_use]
    pub fn notified_as(mut self, text: String) -> Self {
        self.post.get_or_insert_default().notification_text =
            Some(text).filter(|text| !text.is_empty());
        self
    }

    /// Posted with less of the record's description where the rules ask for it; none for an entry
    /// that does not say the description.
    #[must_use]
    pub(crate) fn with_less_description(mut self, less: Option<LessDescription>) -> Self {
        self.post.get_or_insert_default().less_description = less;
        self
    }
}

/// Whether an entry changes what its record's Created card shows: who owns it, who holds its
/// roles, which alerts are linked to it.
pub(crate) fn is_shown_on_card(record: WorkspaceEventType, entry_type: &str) -> bool {
    use WorkspaceEventType as Record;
    match entry_type {
        "OwnerUserAdded" | "OwnerUserRemoved" | "OwnerTeamAdded" | "OwnerTeamRemoved" => matches!(
            record,
            Record::Incident
                | Record::Alert
                | Record::IncidentEpisode
                | Record::AlertEpisode
                | Record::ScheduledMaintenance
        ),
        "IncidentMemberAdded" | "IncidentMemberRemoved" | "AlertLinked" | "AlertUnlinked" => {
            record == Record::Incident
        }
        _ => false,
    }
}

/// What writing and posting a record's feed entry did (`IncidentFeedItemPosted`): the feed row
/// created, and each message it went out as in the record's channels (empty for feed-only entries).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PostedRecordEntry {
    /// The feed row written.
    pub feed_id: String,
    /// The messages posted to the record's channels.
    pub messages: Vec<WorkspacePostedMessage>,
}

/// What records' feeds are written, and their channels told, with.
#[derive(Debug, Clone)]
pub struct RecordFeeds {
    /// Where the records' pages are.
    pub dashboard_url: DashboardUrl,
    /// What posts in their channels.
    pub workspace_messaging: Arc<dyn WorkspaceMessaging>,
}

/// Feed-only [`WorkspaceMessaging`] used when callers deliberately write database feed items
/// without posting to Slack, Microsoft Teams, or Mattermost channels ([`RecordFeeds::default`] and
/// [`RecordFeeds::without_channels`]).
#[derive(Debug, Clone, Copy, Default)]
struct FeedOnlyWorkspaceMessaging;

#[async_trait::async_trait]
impl WorkspaceMessaging for FeedOnlyWorkspaceMessaging {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, _message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

impl Default for RecordFeeds {
    /// Feeds no channel hears of.
    fn default() -> Self {
        Self::new(
            DashboardUrl::default(),
            Arc::new(FeedOnlyWorkspaceMessaging),
        )
    }
}

impl RecordFeeds {
    /// Feeds whose links are on `dashboard_url`, posted through `workspace_messaging`.
    pub fn new(
        dashboard_url: DashboardUrl,
        workspace_messaging: Arc<dyn WorkspaceMessaging>,
    ) -> Self {
        Self {
            dashboard_url,
            workspace_messaging,
        }
    }

    /// Feeds whose links are on `dashboard_url`, which no channel hears of.
    pub(crate) fn without_channels(dashboard_url: &DashboardUrl) -> Self {
        Self::new(dashboard_url.clone(), Arc::new(FeedOnlyWorkspaceMessaging))
    }

    /// A record's page in the Dashboard.
    pub fn link(&self, record: &WorkspaceRecord) -> String {
        page_of(&self.dashboard_url, record)
    }

    /// A record as its entries name it; by its kind alone when it is gone.
    pub async fn name(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
    ) -> Result<RecordName, DbError> {
        let link = self.link(record);
        let (Some(kind), Some(table)) = (kind_of(record.event_type), record.event_type.table())
        else {
            return Ok(RecordName {
                label: "Record",
                number: String::new(),
                link,
            });
        };
        let number = match kind.number {
            None => find_by_id(service, table, &record.id, &["name"])
                .await?
                .as_ref()
                .and_then(|row| text_of(row, "name"))
                .unwrap_or_default()
                .to_string(),
            Some(number) => {
                let prefixed = format!("{number}WithPrefix");
                find_by_id(service, table, &record.id, &[number, &prefixed])
                    .await?
                    .map(|row| display_number(&row, number))
                    .unwrap_or_default()
            }
        };
        Ok(RecordName {
            label: kind.label,
            number,
            link,
        })
    }

    /// Whether a record's feed holds an entry of `event_type` whose words `is_the_one` knows.
    pub async fn has_entry(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        event_type: &str,
        is_the_one: impl Fn(&str) -> bool,
    ) -> Result<bool, DbError> {
        let Some(kind) = kind_of(record.event_type) else {
            return Ok(false);
        };
        has_feed_item(service, kind.feed, &record.id, event_type, None, is_the_one).await
    }

    /// [`Self::has_entry`], of the entries written since `since`.
    pub async fn has_entry_since(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        event_type: &str,
        since: DateTime<Utc>,
        is_the_one: impl Fn(&str) -> bool,
    ) -> Result<bool, DbError> {
        let Some(kind) = kind_of(record.event_type) else {
            return Ok(false);
        };
        let since = Some(since);
        has_feed_item(
            service, kind.feed, &record.id, event_type, since, is_the_one,
        )
        .await
    }

    /// Writes `entry` in a record's feed and queues workspace delivery behind the write without
    /// waiting on slow or hanging chat servers (#21679): whether the feed row was written.
    /// One that could not be is logged, and posted nowhere.
    pub async fn write(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        entry: RecordEntry,
    ) -> bool {
        self.write_inner(service, record, entry, false)
            .await
            .is_ok()
    }

    /// [`Self::write`]: the feed row id and messages posted, none when the entry could not be
    /// written (Node's `IncidentFeedService.postIncidentFeedItem`). Waits for workspace posts so
    /// background callers that store posted message IDs receive them.
    pub async fn write_and_post_entry(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        entry: RecordEntry,
    ) -> Option<PostedRecordEntry> {
        self.write_inner(service, record, entry, true).await.ok()
    }

    /// [`Self::write`] for a caller that retries when the row could not be written (Node's
    /// `throwIfNotWritten`): logs and returns the write error when the feed row fails; once the
    /// row is written, queues workspace delivery without waiting on slow or hanging chat servers
    /// (#21679) and redraws its Created card where applicable.
    pub async fn write_checked(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        entry: RecordEntry,
    ) -> Result<PostedRecordEntry, DbError> {
        self.write_inner(service, record, entry, false).await
    }

    async fn write_inner(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        entry: RecordEntry,
        wait_for_post: bool,
    ) -> Result<PostedRecordEntry, DbError> {
        let Some(kind) = kind_of(record.event_type) else {
            return Err(DbError::BadData(format!(
                "Record kind {:?} has no feed.",
                record.event_type
            )));
        };
        let RecordEntry {
            id,
            event_type,
            markdown,
            more_information,
            display_color,
            user_id,
            api_key,
            posted_at,
            saved_from_chat_message,
            ai_run_id,
            post,
        } = entry;
        let user_id = user_id.filter(|id| !id.is_empty());
        let is_saved = saved_from_chat_message.is_some();
        let mut extra = Map::new();
        if let Some(message) = saved_from_chat_message {
            extra.insert("savedFromChatMessage".to_string(), message);
        }
        if let Some(ai_run_id) = ai_run_id.filter(|id| !id.is_empty()) {
            extra.insert("aiRunId".to_string(), json!(ai_run_id));
        }
        // Only an incident's feed keeps which API key made a change.
        let keeps_keys = find_table(kind.feed.table)
            .is_some_and(|table| table.find_column("apiKeyId").is_some());
        if let Some(key) = api_key
            .api_key_id
            .as_ref()
            .filter(|key| !key.is_empty() && keeps_keys && user_id.is_none())
        {
            let name = api_key
                .api_key_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(UNNAMED_API_KEY_NAME);
            extra.insert("apiKeyId".to_string(), json!(key));
            extra.insert("apiKeyName".to_string(), json!(name));
        }
        let item = FeedItem {
            record_id: record.id.clone(),
            project_id: record.project_id.clone(),
            event_type: event_type.to_string(),
            feed_info_in_markdown: markdown.clone(),
            more_information_in_markdown: more_information,
            display_color,
            user_id: user_id.clone(),
            posted_at: posted_at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            extra,
        };
        let created = match id {
            Some(id) => boxed(|| try_create_feed_item_as(service, kind.feed, id, item)).await,
            None => boxed(|| try_create_feed_item(service, kind.feed, item)).await,
        };
        let created = match created {
            Ok(row) => row,
            Err(error) => {
                tracing::error!(
                    "{}: a feed item was not written (project {}, record {}): {error}",
                    kind.feed.table,
                    record.project_id,
                    record.id
                );
                return Err(error);
            }
        };
        let feed_id = created
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut posted = Vec::new();
        if let Some(post) = post {
            // A note saved from a chat message says who wrote it itself.
            let author = if post.leads_with_author && !is_saved {
                EntryAuthor::of(user_id.as_deref(), &api_key)
            } else {
                EntryAuthor::default()
            };
            let mut message = entry_message(record.clone(), event_type, markdown, author);
            if let Some(kinds) = post.update_kinds {
                message.update_kinds = Some(kinds);
            }
            if !post.created_card_facts.is_empty() {
                message.created_card_facts = Some(post.created_card_facts);
            }
            message.except_channel = post.except_channel;
            message.blocks = post.blocks;
            message.notification_text = post.notification_text;
            message.less_description = post.less_description;
            if wait_for_post {
                posted = self.workspace_messaging.post_message(&message).await;
            } else {
                self.workspace_messaging.post_message_soon(&message).await;
            }
        }
        if is_shown_on_card(record.event_type, event_type) {
            self.workspace_messaging
                .refresh_announcement_card(record)
                .await;
        }
        Ok(PostedRecordEntry {
            feed_id,
            messages: posted,
        })
    }
}

/// The number a record is called by: with its prefix, else "#7".
pub fn display_number(row: &Map<String, Value>, column: &str) -> String {
    let prefixed = text_of(row, &format!("{column}WithPrefix"))
        .map(str::trim)
        .unwrap_or_default();
    if prefixed.is_empty() {
        row.get(column)
            .filter(|number| !number.is_null())
            .map(|number| format!("#{}", number.to_string().trim_matches('"')))
            .unwrap_or_default()
    } else {
        prefixed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkspaceEventType as Record;

    fn name(number: &str) -> RecordName {
        RecordName {
            label: "Incident",
            number: number.to_string(),
            link: "https://ou.test/dashboard/p/incidents/i".to_string(),
        }
    }

    #[test]
    fn a_record_is_named_by_its_number() {
        assert_eq!(
            name("INC-7").markdown().to_string(),
            "[Incident INC-7](https://ou.test/dashboard/p/incidents/i)"
        );
        assert_eq!(
            name("").labelled("Maintenance Event").to_string(),
            "[Maintenance Event](https://ou.test/dashboard/p/incidents/i)"
        );
        let row = |row: Value| row.as_object().cloned().unwrap_or_default();
        assert_eq!(
            display_number(
                &row(json!({ "alertNumber": 7, "alertNumberWithPrefix": "AL-7" })),
                "alertNumber"
            ),
            "AL-7"
        );
        assert_eq!(
            display_number(
                &row(json!({ "alertNumber": 7, "alertNumberWithPrefix": null })),
                "alertNumber"
            ),
            "#7"
        );
        assert_eq!(display_number(&row(json!({})), "alertNumber"), "");
    }

    #[test]
    fn a_record_s_page_is_its_kind_s() {
        let feeds = RecordFeeds {
            dashboard_url: DashboardUrl::new(true, "ou.test"),
            ..RecordFeeds::default()
        };
        for (record, page) in [
            (Record::Incident, "incidents"),
            (Record::AlertEpisode, "alerts/episodes"),
            (Record::ScheduledMaintenance, "scheduled-maintenance-events"),
            (Record::OnCallDutyPolicy, "on-call-duty/policies"),
        ] {
            assert_eq!(
                feeds.link(&WorkspaceRecord::new("p", record, "r")),
                format!("https://ou.test/dashboard/p/{page}/r")
            );
        }
    }

    #[test]
    fn the_card_is_drawn_again_for_who_is_on_the_record() {
        assert!(is_shown_on_card(Record::Alert, "OwnerUserAdded"));
        assert!(is_shown_on_card(Record::Incident, "IncidentMemberRemoved"));
        assert!(is_shown_on_card(Record::Incident, "AlertLinked"));
        assert!(!is_shown_on_card(
            Record::OnCallDutyPolicy,
            "OwnerUserAdded"
        ));
        assert!(!is_shown_on_card(Record::Incident, "PrivateNote"));
    }

    #[test]
    fn an_entry_is_by_a_person_or_an_api_key() {
        let mut props = InteractionProps {
            api_key_id: Some("k".to_string()),
            api_key_name: Some("CI".to_string()),
            ..InteractionProps::default()
        };
        let by_key = RecordEntry::new("IncidentUpdated", "x").made_by(Some(""), &props);
        assert_eq!(by_key.user_id, None);
        assert_eq!(by_key.api_key.api_key_name.as_deref(), Some("CI"));
        props.user_id = Some("ana".to_string());
        let by_ana = RecordEntry::new("IncidentUpdated", "x").made_by(None, &props);
        assert_eq!(by_ana.user_id.as_deref(), Some("ana"));
        assert_eq!(by_ana.api_key, FeedApiKeyActor::default());
        let by_bob = by_ana.made_by(Some("bob"), &props);
        assert_eq!(by_bob.user_id.as_deref(), Some("bob"));

        let rich = RecordEntry::new("IncidentUpdated", "body")
            .shown_on_card_as(vec!["Severity: Sev1".to_string()])
            .except_in(None)
            .with_blocks(Vec::new());
        assert!(rich.post.is_some());
    }
}
