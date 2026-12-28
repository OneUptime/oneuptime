//! The topic of a record's channels, kept as the record changes (Node's `WorkspaceChannelTopic`
//! and `WorkspaceChannelTopicFacts`).
//!
//! A topic somebody set in the channel themselves is left as it is, and so is that of a channel a
//! rule keeps none for. Changes settle first: a severity and a title edited one after the other
//! are one update of the topic.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceType,
};
use ou_model_hooks::feed::user_text;
use ou_runtime::again::until_it_works;
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::live::{self, hash_of, Kept, NewKept};
use super::reads::{Connection, Reads, Unread, RECORD};
use super::record::RecordFacts;
use super::rule::{is_channel_of_rule, ChannelRule};
use super::topic_text::{max_length, normalize, topic, TopicFacts};
use super::RecordChannels;

/// How long changes settle before they are one update (`SETTLE_TIME_IN_MS`).
const SETTLE_TIME: Duration = Duration::from_secs(5);

/// How many records' topics are updated at once (`MAX_REFRESHES_AT_ONCE`).
const UPDATES_AT_ONCE: usize = 4;

/// The updates that wait on this server.
#[derive(Clone)]
pub(crate) struct Waiting {
    records: Arc<Mutex<HashSet<String>>>,
    turns: Arc<Semaphore>,
    settle: Duration,
}

impl Default for Waiting {
    fn default() -> Self {
        Self {
            records: Arc::default(),
            turns: Arc::new(Semaphore::new(UPDATES_AT_ONCE)),
            settle: SETTLE_TIME,
        }
    }
}

impl Waiting {
    /// How long changes settle (none in tests).
    #[cfg(any(test, feature = "testkit"))]
    pub(crate) fn with_settle_time(mut self, settle: Duration) -> Self {
        self.settle = settle;
        self
    }
}

/// Whether OneUptime may replace a channel's topic (`isOneUptimes`): it set it itself, or nobody
/// did.
fn is_ours(
    current: &str,
    wanted: &str,
    is_set_by_bot: Option<bool>,
    last_set: Option<&str>,
) -> bool {
    current.is_empty()
        || current == wanted
        || is_set_by_bot.unwrap_or_else(|| last_set == Some(current))
}

/// Whether every rule that asked for a channel keeps its topic: one that does not leaves it to
/// people.
fn keeps_topic(channel: &WorkspaceRecordChannel, rules: &[ChannelRule]) -> bool {
    let mut of_channel = rules
        .iter()
        .filter(|rule| is_channel_of_rule(channel, &rule.id))
        .peekable();
    of_channel.peek().is_some() && of_channel.all(ChannelRule::keeps_topic)
}

impl RecordChannels {
    /// What a record's topic says.
    async fn topic_facts(
        &self,
        record: &WorkspaceRecord,
        facts: &RecordFacts,
    ) -> Result<TopicFacts, sqlx::Error> {
        Ok(TopicFacts {
            severity: facts.severity_name.clone().unwrap_or_default(),
            state: facts.state_name.clone().unwrap_or_default(),
            lead: self.lead_of(record).await?,
            title: facts.title.clone(),
        })
    }

    /// The project's primary incident role, and who holds it on this incident or episode.
    async fn lead_of(
        &self,
        record: &WorkspaceRecord,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        let sql = match record.event_type {
            WorkspaceEventType::Incident => {
                r#"SELECT r."name", m."userId" FROM "IncidentMember" m
                   JOIN "IncidentRole" r ON r."_id" = m."incidentRoleId" AND r."deletedAt" IS NULL
                   WHERE m."incidentId" = $1 AND r."isPrimaryRole" AND m."deletedAt" IS NULL
                   ORDER BY m."createdAt" LIMIT 1"#
            }
            WorkspaceEventType::IncidentEpisode => {
                r#"SELECT r."name", m."userId" FROM "IncidentEpisodeRoleMember" m
                   JOIN "IncidentRole" r ON r."_id" = m."incidentRoleId" AND r."deletedAt" IS NULL
                   WHERE m."incidentEpisodeId" = $1 AND r."isPrimaryRole" AND m."deletedAt" IS NULL
                   ORDER BY m."createdAt" LIMIT 1"#
            }
            _ => return Ok(None),
        };
        let Ok(id) = Uuid::try_parse(&record.id) else {
            return Ok(None);
        };
        let lead: Option<(Option<String>, Uuid)> = sqlx::query_as(sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        let Some((Some(role), user_id)) = lead else {
            return Ok(None);
        };
        let name = user_text(
            &self.service,
            &user_id.to_string(),
            Some(&record.project_id),
        )
        .await
        .unwrap_or_default();
        Ok((!name.trim().is_empty()).then_some((role, name)))
    }

    /// Gives channels just opened for a record their topic.
    pub(crate) async fn set_topic_on_new(
        &self,
        reads: &Reads,
        connection: &Connection,
        channels: &[WorkspaceRecordChannel],
    ) {
        let workspace = connection.workspace_type;
        let Some(key) = live::topic_key(&reads.record).filter(|_| max_length(workspace).is_some())
        else {
            return;
        };
        let channels: Vec<&WorkspaceRecordChannel> = channels
            .iter()
            .filter(|channel| keeps_topic(channel, &reads.rules))
            .collect();
        if channels.is_empty() {
            return;
        }
        let topic = match self.topic_facts(&reads.record, &reads.facts).await {
            Ok(facts) => topic(workspace, &facts),
            Err(error) => {
                tracing::error!(
                    record_id = %reads.record.id,
                    error = %error,
                    "what a record's new channels' topic says could not be read"
                );
                return;
            }
        };
        if topic.is_empty() {
            return;
        }
        for channel in channels {
            let set = self
                .posts
                .set_topic(workspace, &connection.auth, &channel.id, &topic)
                .await;
            match set {
                Ok(()) => {
                    self.remember_topic(&reads.record, &key, channel, None, &topic)
                        .await;
                }
                Err(reason) => self.warn_of_topic(channel, &reason),
            }
        }
    }

    fn warn_of_topic(&self, channel: &WorkspaceRecordChannel, reason: &str) {
        tracing::warn!(
            workspace = channel.workspace_type.as_str(),
            channel = %channel.name,
            reason,
            "the topic of a record's channel was not set"
        );
    }

    async fn remember_topic(
        &self,
        record: &WorkspaceRecord,
        key: &str,
        channel: &WorkspaceRecordChannel,
        before: Option<&Kept>,
        topic: &str,
    ) {
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return;
        };
        let hash = hash_of(topic);
        let kept = match before {
            Some(before) => {
                let mut data = before.data.clone();
                data["topic"] = json!(topic);
                live::save(&self.pool, before, "", &hash, &data).await
            }
            None => {
                live::insert(
                    &self.pool,
                    NewKept {
                        project_id,
                        key,
                        workspace_type: channel.workspace_type,
                        is_chat: false,
                        channel_id: &channel.id,
                        channel_name: &channel.name,
                        team_id: channel.team_id.as_deref(),
                        message_id: "",
                        content_hash: &hash,
                        data: &json!({ "topic": topic }),
                    },
                )
                .await
            }
        };
        if let Err(error) = kept {
            tracing::error!(
                record_id = %record.id,
                error = %error,
                "the topic OneUptime gave a channel could not be kept"
            );
        }
    }

    /// Updates the topic of a record's channels once its changes settled.
    pub(crate) fn refresh_topic_soon(&self, record: &WorkspaceRecord) {
        let Some(key) = live::topic_key(record) else {
            return;
        };
        if !self.topics.records.lock().insert(key.clone()) {
            return;
        }
        let (this, record) = (self.clone(), record.clone());
        ou_runtime::requests::spawn(async move {
            tokio::time::sleep(this.topics.settle).await;
            this.topics.records.lock().remove(&key);
            let Ok(_turn) = this.topics.turns.acquire().await else {
                return;
            };
            let set = until_it_works("setting the topic of a record's channels", || {
                this.refresh_topic(&record)
            });
            if let Err(error) = set.await {
                tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "the topic of a record's channels could not be updated"
                );
            }
        });
    }

    /// Makes the topic of a record's channels say what the record is now.
    pub(crate) async fn refresh_topic(&self, record: &WorkspaceRecord) -> Result<(), Unread> {
        let (Some(key), Ok(project_id)) =
            (live::topic_key(record), Uuid::try_parse(&record.project_id))
        else {
            return Ok(());
        };
        let reads = self.read(record).await?;
        let Some(reads) = reads.filter(|reads| !reads.facts.channels().is_empty()) else {
            return Ok(());
        };
        let facts = self.topic_facts(record, &reads.facts).await;
        let facts = facts.map_err(Unread::of(RECORD))?;
        let _lock = self
            .lock_for_project_or_again(&record.project_id, &key)
            .await?;
        let kept = live::find(&self.pool, project_id, &key, None).await?;
        for channel in reads.facts.channels() {
            let workspace = channel.workspace_type;
            let Some(connection) = reads.connection(workspace) else {
                continue;
            };
            // One that is archived as the record ends has its last topic.
            let is_archived = reads.facts.is_over
                && reads
                    .rules
                    .iter()
                    .any(|rule| rule.archives_channel() && is_channel_of_rule(channel, &rule.id));
            let wanted = topic(workspace, &facts);
            if is_archived || wanted.is_empty() || !keeps_topic(channel, &reads.rules) {
                continue;
            }
            let before = kept
                .iter()
                .find(|kept| kept.workspace_type == workspace && kept.channel_id == channel.id);
            self.keep_topic(record, &key, connection, channel, before, &wanted)
                .await;
        }
        Ok(())
    }

    async fn keep_topic(
        &self,
        record: &WorkspaceRecord,
        key: &str,
        connection: &Connection,
        channel: &WorkspaceRecordChannel,
        before: Option<&Kept>,
        topic: &str,
    ) {
        let workspace: WorkspaceType = channel.workspace_type;
        let wanted = normalize(workspace, topic);
        let last_set = before
            .and_then(|kept| kept.data.get("topic"))
            .and_then(serde_json::Value::as_str)
            .map(|last| normalize(workspace, last));
        if last_set.as_ref() == Some(&wanted) {
            return;
        }
        let update = async {
            let Some(now) = self
                .posts
                .topic(workspace, &connection.auth, &channel.id)
                .await?
            else {
                return Ok(false);
            };
            let current = normalize(workspace, &now.text);
            if !is_ours(&current, &wanted, now.is_set_by_bot, last_set.as_deref()) {
                return Ok(false);
            }
            if current != wanted {
                self.posts
                    .set_topic(workspace, &connection.auth, &channel.id, topic)
                    .await?;
            }
            Ok::<_, String>(true)
        };
        match update.await {
            Ok(true) => {
                self.remember_topic(record, key, channel, before, topic)
                    .await;
            }
            Ok(false) => {}
            Err(reason) => self.warn_of_topic(channel, &reason),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_topic_a_person_set_is_left_to_them() {
        assert!(is_ours("", "new", None, None));
        assert!(is_ours("new", "new", Some(false), None));
        // Slack says who set it.
        assert!(is_ours("old", "new", Some(true), None));
        assert!(!is_ours("mine", "new", Some(false), Some("mine")));
        // Elsewhere, the last one OneUptime set is its own.
        assert!(is_ours("old", "new", None, Some("old")));
        assert!(!is_ours("mine", "new", None, Some("old")));
        assert!(!is_ours("mine", "new", None, None));
    }
}
