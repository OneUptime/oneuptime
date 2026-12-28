//! The messages OneUptime edits later, kept in `WorkspaceLiveMessage` with where each is (Node's
//! `WorkspaceLiveMessages`, `WorkspaceRecordAnnouncementCard`, `WorkspaceRecordThreads` and
//! `WorkspaceCreatedCardFacts`): a record's Created card, the note naming who could not be added
//! to a channel, a channel's topic.

use std::collections::HashMap;

use ou_config::each_once;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceType};
use ou_runtime::again::until_it_works;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::card::{self, CardState};
use super::card_lines;
use super::notification_text::notification_text;
use super::reads::{Connection, Unread, RECORD};
use super::RecordChannels;
use crate::workspace_bot_posts::{BotPost, MessagePlace, PostBlock, PostButton, PostedThread};

/// The key of the notes naming who could not be added to a channel: one in each channel.
pub(crate) const MEMBERS_NOT_ADDED_KEY: &str = "ChannelMembersNotAdded";

/// The longest id the columns keep whole; a message in a place with a longer one is not kept.
const MAX_STORED_LENGTH: usize = 500;

/// The most blocks of a message that is edited later: a longer one is posted in several.
const MAX_BLOCKS_IN_ONE_POST: usize = 40;

/// What a kind of record is called in the keys of its messages; none for a kind whose card is not
/// edited.
fn key_word(event_type: WorkspaceEventType) -> Option<&'static str> {
    match event_type {
        WorkspaceEventType::Incident => Some("incident"),
        WorkspaceEventType::Alert => Some("alert"),
        WorkspaceEventType::IncidentEpisode => Some("incident-episode"),
        WorkspaceEventType::AlertEpisode => Some("alert-episode"),
        WorkspaceEventType::ScheduledMaintenance => Some("scheduled-maintenance"),
        _ => None,
    }
}

fn key_of(kind: &str, record: &WorkspaceRecord) -> Option<String> {
    let word = key_word(record.event_type)?;
    Some(format!("{kind}:{word}:{}", record.id.to_lowercase()))
}

/// The key a record's Created card is kept under (`forRecordAnnouncement`).
pub(crate) fn announcement_key(record: &WorkspaceRecord) -> Option<String> {
    key_of("RecordAnnouncement", record)
}

/// The key the topic of a record's channels is kept under (`forChannelTopic`).
pub(crate) fn topic_key(record: &WorkspaceRecord) -> Option<String> {
    key_of("ChannelTopic", record)
}

/// Blocks as a kept message holds them (`WorkspaceMessageBlock`).
pub(crate) fn blocks_json(blocks: &[PostBlock]) -> Value {
    let of = |kind: &str, text: &str| json!({ "_type": kind, "text": text });
    let buttons_of = |buttons: &[PostButton]| -> Vec<Value> {
        buttons
            .iter()
            .map(|button| {
                json!({
                    "_type": "WorkspacePayloadButton",
                    "title": button.title,
                    "value": button.value,
                    "actionId": button.action_id,
                    "url": button.url,
                    "isPrimary": button.is_primary,
                })
            })
            .collect()
    };
    Value::Array(
        blocks
            .iter()
            .map(|block| match block {
                PostBlock::Header(text) => of("WorkspacePayloadHeader", text),
                PostBlock::Markdown(text) => of("WorkspacePayloadMarkdown", text),
                PostBlock::Context(text) => of("WorkspacePayloadContext", text),
                PostBlock::Divider => json!({ "_type": "WorkspacePayloadDivider" }),
                PostBlock::Buttons(buttons) => json!({
                    "_type": "WorkspacePayloadButtons",
                    "buttons": buttons_of(buttons),
                }),
                PostBlock::Menu(entries) => json!({
                    "_type": "WorkspacePayloadButtons",
                    "buttons": [],
                    "menuButtons": buttons_of(entries),
                }),
                PostBlock::LinkButton {
                    title,
                    action_id,
                    url,
                } => json!({
                    "_type": "WorkspacePayloadButtons",
                    "buttons": [{
                        "_type": "WorkspacePayloadButton",
                        "title": title,
                        "value": action_id,
                        "actionId": action_id,
                        "url": url,
                        "isPrimary": true,
                    }],
                }),
            })
            .collect(),
    )
}

/// The text blocks a kept message holds.
pub(crate) fn blocks_of(json: Option<&Value>) -> Vec<PostBlock> {
    json.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| {
            let text = || Some(block.get("text")?.as_str()?.to_string());
            match block.get("_type")?.as_str()? {
                "WorkspacePayloadHeader" => text().map(PostBlock::Header),
                "WorkspacePayloadMarkdown" => text().map(PostBlock::Markdown),
                "WorkspacePayloadContext" => text().map(PostBlock::Context),
                "WorkspacePayloadDivider" => Some(PostBlock::Divider),
                _ => None,
            }
        })
        .collect()
}

/// Tells whether a message says what it said when it was last posted or edited.
pub(crate) fn content_hash(blocks: &[PostBlock]) -> String {
    hash_of(&blocks_json(blocks).to_string())
}

pub(crate) fn hash_of(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// The key of the places somebody paged about an incident or an alert from
/// (`forOnCallPageRequest`); none for the other kinds.
pub(crate) fn page_request_key(record: &WorkspaceRecord) -> Option<String> {
    match record.event_type {
        WorkspaceEventType::Incident | WorkspaceEventType::Alert => {
            key_of("OnCallPageRequest", record)
        }
        _ => None,
    }
}

/// The key of the message that follows an on-call run (`forOnCallPolicyRun`).
pub(crate) fn on_call_run_key(run_id: Uuid) -> String {
    format!("OnCallPolicyRun:{run_id}")
}

/// The strings of a list, each once.
fn strings(json: Option<&Value>) -> Vec<String> {
    let texts = json.and_then(Value::as_array).into_iter().flatten();
    let texts = texts.filter_map(Value::as_str);
    let texts = each_once(texts.filter(|text| !text.trim().is_empty()));
    texts.into_iter().map(str::to_string).collect()
}

/// A message kept to be edited.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Kept {
    id: Uuid,
    pub(crate) workspace_type: WorkspaceType,
    pub(crate) is_chat: bool,
    pub(crate) channel_id: String,
    pub(crate) team_id: Option<String>,
    message_id: String,
    content_hash: String,
    /// What it remembers (`WorkspaceLiveMessageData`).
    pub(crate) data: Value,
}

impl Kept {
    fn text(&self, key: &str) -> Option<&str> {
        self.data
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    }

    /// The message a thread about the record hangs from in this channel (`getThreadRootId`).
    fn thread_root(&self) -> Option<&str> {
        self.text("threadRootMessageId")
            .or_else(|| Some(self.message_id.trim()).filter(|id| !id.is_empty()))
    }
}

/// A message to keep.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NewKept<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) key: &'a str,
    pub(crate) workspace_type: WorkspaceType,
    pub(crate) is_chat: bool,
    pub(crate) channel_id: &'a str,
    pub(crate) channel_name: &'a str,
    pub(crate) team_id: Option<&'a str>,
    /// Empty for what is no message: a channel's topic.
    pub(crate) message_id: &'a str,
    pub(crate) content_hash: &'a str,
    pub(crate) data: &'a Value,
}

/// The messages kept under a key, the oldest first (`findByMessageKey`).
pub(crate) async fn find(
    pool: &PgPool,
    project_id: Uuid,
    key: &str,
    channel_id: Option<&str>,
) -> Result<Vec<Kept>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "workspaceType", "destinationType", "channelId", "teamId", "messageId",
                  "contentHash", "messageData"
           FROM "WorkspaceLiveMessage"
           WHERE "projectId" = $1 AND "messageKey" = $2 AND "deletedAt" IS NULL
             AND ($3::text IS NULL OR "channelId" = $3)
           ORDER BY "createdAt", "_id""#,
    )
    .bind(project_id)
    .bind(key)
    .bind(channel_id)
    .fetch_all(pool)
    .await?;
    read(&rows)
}

fn read(rows: &[PgRow]) -> Result<Vec<Kept>, sqlx::Error> {
    rows.iter()
        .filter_map(|row| {
            let workspace = row.try_get::<String, _>("workspaceType").ok()?;
            let workspace_type = WorkspaceType::from_value(&workspace)?;
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .map(Option::unwrap_or_default)
            };
            Some((|| {
                Ok(Kept {
                    id: row.try_get("_id")?,
                    workspace_type,
                    is_chat: text("destinationType")? == "Chat",
                    channel_id: text("channelId")?,
                    team_id: row.try_get("teamId")?,
                    message_id: text("messageId")?,
                    content_hash: text("contentHash")?,
                    data: row
                        .try_get::<Option<Value>, _>("messageData")?
                        .unwrap_or_else(|| json!({})),
                })
            })())
        })
        .collect()
}

/// Keeps a message. One in a place whose ids the columns cannot keep whole is left out: it could
/// not be edited.
pub(crate) async fn insert(pool: &PgPool, kept: NewKept<'_>) -> Result<(), sqlx::Error> {
    let is_stored = |id: &str| id.len() <= MAX_STORED_LENGTH;
    if kept.channel_id.is_empty()
        || ![
            kept.channel_id,
            kept.message_id,
            kept.team_id.unwrap_or_default(),
        ]
        .into_iter()
        .all(is_stored)
    {
        tracing::error!(
            project_id = %kept.project_id,
            key = kept.key,
            "a workspace message is in a channel whose id is too long to keep, so it is not updated in place"
        );
        return Ok(());
    }
    sqlx::query(
        r#"INSERT INTO "WorkspaceLiveMessage"
               ("_id", "projectId", "workspaceType", "messageKey", "destinationType", "channelId",
                "channelName", "teamId", "messageId", "contentHash", "messageData",
                "createdAt", "updatedAt", "version", "createdByActorType")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NOW(), NOW(), 1, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(kept.project_id)
    .bind(kept.workspace_type.as_str())
    .bind(kept.key)
    .bind(if kept.is_chat { "Chat" } else { "Channel" })
    .bind(kept.channel_id)
    .bind(ou_markdown::cut_to_length(
        kept.channel_name,
        MAX_STORED_LENGTH,
    ))
    .bind(kept.team_id)
    .bind(kept.message_id)
    .bind(kept.content_hash)
    .bind(kept.data)
    .execute(pool)
    .await?;
    Ok(())
}

/// Saves what a kept message says now, and what it remembers.
pub(crate) async fn save(
    pool: &PgPool,
    kept: &Kept,
    message_id: &str,
    content_hash: &str,
    data: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "WorkspaceLiveMessage"
           SET "messageId" = $2, "contentHash" = $3, "messageData" = $4, "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(kept.id)
    .bind(message_id)
    .bind(content_hash)
    .bind(data)
    .execute(pool)
    .await?;
    Ok(())
}

/// Saves what a kept message remembers.
pub(crate) async fn remember(pool: &PgPool, kept: &Kept, data: &Value) -> Result<(), sqlx::Error> {
    save(pool, kept, &kept.message_id, &kept.content_hash, data).await
}

/// Where a record's Created card shows every one of some facts (`WorkspaceCreatedCardCoverage`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Coverage {
    pub(crate) shown_in: Vec<(WorkspaceType, String)>,
    /// Whether some channel's card lacks one of them.
    pub(crate) is_missing_somewhere: bool,
}

fn coverage(kept: &[Kept], facts: &[String]) -> Coverage {
    let mut shown: Vec<((WorkspaceType, &str), Vec<String>)> = Vec::new();
    for card in kept {
        if !card
            .data
            .get("createdCardFacts")
            .is_some_and(Value::is_array)
        {
            continue;
        }
        let place = (card.workspace_type, card.channel_id.as_str());
        let facts = strings(card.data.get("createdCardFacts"));
        match shown.iter_mut().find(|(known, _)| *known == place) {
            Some((_, known)) => known.extend(facts),
            None => shown.push((place, facts)),
        }
    }
    let mut coverage = Coverage::default();
    for ((workspace_type, channel_id), shown) in shown {
        if facts.iter().all(|fact| shown.contains(fact)) {
            coverage
                .shown_in
                .push((workspace_type, channel_id.to_string()));
        } else {
            coverage.is_missing_somewhere = true;
        }
    }
    coverage
}

impl RecordChannels {
    /// Where a record's Created card was posted already.
    pub(crate) async fn where_announced(
        &self,
        record: &WorkspaceRecord,
    ) -> Result<Vec<(WorkspaceType, String)>, sqlx::Error> {
        let (Some(key), Ok(project_id)) = (
            announcement_key(record),
            Uuid::try_parse(&record.project_id),
        ) else {
            return Ok(Vec::new());
        };
        let kept = find(&self.pool, project_id, &key, None).await?;
        // The first message of a thread is kept there too, without what a card says.
        let is_card = |kept: &Kept| {
            let data = &kept.data;
            data.get("leadBlocks").is_some() || data.get("createdCardFacts").is_some()
        };
        Ok(kept
            .into_iter()
            .filter(is_card)
            .map(|card| (card.workspace_type, card.channel_id))
            .collect())
    }

    /// Where a record's card says what a message would only say again.
    pub(crate) async fn where_shown(
        &self,
        record: &WorkspaceRecord,
        facts: Option<&[String]>,
    ) -> Coverage {
        let facts = strings(facts.map(|facts| json!(facts)).as_ref());
        let (Some(key), Ok(project_id)) = (
            announcement_key(record),
            Uuid::try_parse(&record.project_id),
        ) else {
            return Coverage::default();
        };
        if facts.is_empty() {
            return Coverage::default();
        }
        match find(&self.pool, project_id, &key, None).await {
            Ok(kept) => coverage(&kept, &facts),
            Err(error) => {
                tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "what a record's Created card says could not be read, so a message held for it is posted"
                );
                Coverage::default()
            }
        }
    }

    /// The message each channel's thread about a record hangs from, by the channel's id
    /// (`getThreadRootsByWorkspace`).
    pub(crate) async fn thread_roots(
        &self,
        record: &WorkspaceRecord,
        workspace_type: WorkspaceType,
    ) -> HashMap<String, String> {
        let (Some(key), Ok(project_id)) = (
            announcement_key(record),
            Uuid::try_parse(&record.project_id),
        ) else {
            return HashMap::new();
        };
        let kept = match find(&self.pool, project_id, &key, None).await {
            Ok(kept) => kept,
            Err(error) => {
                tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "the threads about a record could not be read, so its updates are posted in the channels"
                );
                Vec::new()
            }
        };
        let mut roots = HashMap::new();
        for card in kept.iter().filter(|card| {
            card.workspace_type == workspace_type && !card.is_chat && !card.channel_id.is_empty()
        }) {
            if let Some(root) = card.thread_root() {
                roots
                    .entry(card.channel_id.clone())
                    .or_insert_with(|| root.to_string());
            }
        }
        roots
    }

    /// Remembers the message later ones about the record answer in a channel: the first one posted
    /// where there was none, and the new one where the thread's was deleted
    /// (`recordRootsAfterSend`).
    pub(crate) async fn keep_thread_roots(
        &self,
        record: &WorkspaceRecord,
        workspace_type: WorkspaceType,
        known: &HashMap<String, String>,
        posted: &[PostedThread],
    ) {
        let (Some(key), Ok(project_id)) = (
            announcement_key(record),
            Uuid::try_parse(&record.project_id),
        ) else {
            return;
        };
        let new: Vec<&PostedThread> = posted
            .iter()
            .filter(|post| post.is_thread_gone || !known.contains_key(&post.channel_id))
            .collect();
        if new.is_empty() {
            return;
        }
        let Some(_lock) = self.lock_for_project(&record.project_id, &key).await else {
            tracing::warn!(
                record_id = %record.id,
                project_id = %record.project_id,
                key = %key,
                "timed out waiting for record lock to save thread roots"
            );
            return;
        };
        let remember = async {
            let kept = find(&self.pool, project_id, &key, None).await?;
            for post in new {
                let root = post.first_thread_id.as_ref().unwrap_or(&post.thread_id);
                if root.is_empty() {
                    continue;
                }
                let before = kept.iter().find(|card| {
                    card.workspace_type == workspace_type
                        && !card.is_chat
                        && card.channel_id == post.channel_id
                });
                match before {
                    Some(card) if post.is_thread_gone => {
                        let mut data = card.data.clone();
                        data["threadRootMessageId"] = json!(root);
                        save(
                            &self.pool,
                            card,
                            &card.message_id,
                            &card.content_hash,
                            &data,
                        )
                        .await?;
                    }
                    Some(_) => {}
                    None => {
                        insert(
                            &self.pool,
                            NewKept {
                                project_id,
                                key: &key,
                                workspace_type,
                                is_chat: false,
                                channel_id: &post.channel_id,
                                channel_name: &post.channel_name,
                                team_id: post.team_id.as_deref(),
                                message_id: root,
                                content_hash: "",
                                data: &json!({}),
                            },
                        )
                        .await?;
                    }
                }
            }
            Ok::<_, sqlx::Error>(())
        };
        if let Err(error) = remember.await {
            tracing::error!(
                record_id = %record.id,
                error = %error,
                "the threads about a record could not be kept"
            );
        }
    }

    /// Keeps messages just posted under `key`, to edit them later (`keepPosts`): what each opens
    /// with, for what follows it to be drawn again. One too long to edit is kept only as a
    /// record's card, for the threads that hang from it.
    pub(crate) async fn keep_posts(
        &self,
        project_id: Uuid,
        key: &str,
        post: &BotPost<'_>,
        lead: &[PostBlock],
        card_facts: Option<&[String]>,
        posted: &[PostedThread],
    ) {
        let is_too_long = post.blocks.len() > MAX_BLOCKS_IN_ONE_POST;
        if is_too_long && !key.starts_with("RecordAnnouncement:") {
            return;
        }
        let mut data = Map::new();
        if !is_too_long {
            data.insert("leadBlocks".to_string(), blocks_json(lead));
        }
        if let Some(facts) = card_facts {
            data.insert(
                "createdCardFacts".to_string(),
                json!(strings(Some(&json!(facts)))),
            );
        }
        let data = Value::Object(data);
        let hash = if is_too_long {
            String::new()
        } else {
            content_hash(post.blocks)
        };
        for message in posted {
            let message_id = message
                .first_thread_id
                .as_ref()
                .unwrap_or(&message.thread_id);
            if message_id.is_empty() {
                continue;
            }
            let kept = NewKept {
                project_id,
                key,
                workspace_type: post.workspace_type,
                is_chat: post.chat_ids.contains(&message.channel_id),
                channel_id: &message.channel_id,
                channel_name: &message.channel_name,
                team_id: post.team_id.or(message.team_id.as_deref()),
                message_id,
                content_hash: &hash,
                data: &data,
            };
            // A record's Created card is posted only where none is kept.
            let kept = until_it_works("keeping a message posted in a chat", || {
                insert(&self.pool, kept)
            });
            if let Err(error) = kept.await {
                tracing::error!(
                    %project_id,
                    error = %error,
                    "a workspace message was posted, but could not be kept to update it later"
                );
            }
        }
    }

    /// Edits a kept message to say `blocks`, or posts it again where somebody deleted it
    /// (`updateKept`). One that says so already is left as it is. Its notification shows `text`,
    /// or its first words. A person's own message is edited only in the workspace it was sent
    /// through, and one they deleted stays deleted.
    pub(crate) async fn update_kept(
        &self,
        project_id: Uuid,
        connection: &Connection,
        kept: &Kept,
        blocks: &[PostBlock],
        text: Option<&str>,
        data: &Value,
    ) -> Result<(), sqlx::Error> {
        let hash = content_hash(blocks);
        if hash == kept.content_hash || kept.message_id.is_empty() {
            if *data != kept.data {
                remember(&self.pool, kept, data).await?;
            }
            return Ok(());
        }
        if kept
            .text("workspaceProjectId")
            .is_some_and(|workspace| workspace != connection.auth.workspace_project_id.trim())
        {
            tracing::debug!(
                %project_id,
                workspace = kept.workspace_type.as_str(),
                "the project is connected to another workspace than a kept message was sent through: it was not updated"
            );
            return Ok(());
        }
        let text = text
            .map(str::to_string)
            .or_else(|| notification_text(blocks));
        let parent = kept.text("parentMessageId");
        // Where a personal chat of Microsoft Teams is, which no list of the connection's says.
        let in_chat = kept
            .text("serviceUrl")
            .filter(|_| kept.is_chat)
            .map(|service_url| {
                let auth = connection.auth.clone();
                auth.reaching_chat(&kept.channel_id, service_url)
            });
        let updated = self
            .posts
            .update_message(
                kept.workspace_type,
                in_chat.as_ref().unwrap_or(&connection.auth),
                &MessagePlace {
                    channel_id: &kept.channel_id,
                    team_id: kept.team_id.as_deref(),
                    is_chat: kept.is_chat,
                    message_id: &kept.message_id,
                    parent_message_id: parent,
                },
                blocks,
                text.as_deref(),
            )
            .await;
        let refused = match updated {
            Ok(()) => return save(&self.pool, kept, &kept.message_id, &hash, data).await,
            Err(refused) => refused,
        };
        if !refused.is_gone {
            tracing::error!(
                %project_id,
                workspace = kept.workspace_type.as_str(),
                channel_id = %kept.channel_id,
                reason = %refused.reason,
                "a workspace message could not be updated in place"
            );
            return Ok(());
        }
        if kept.text("directMessageUserId").is_some() {
            return Ok(());
        }
        let channel = [kept.channel_id.clone()];
        let threads: HashMap<String, String> = parent
            .map(|parent| (kept.channel_id.clone(), parent.to_string()))
            .into_iter()
            .collect();
        let mut post = BotPost::new(kept.workspace_type, blocks);
        if kept.is_chat {
            post.chat_ids = &channel;
        } else {
            post.channel_ids = &channel;
        }
        post.team_id = kept.team_id.as_deref();
        post.text = text.as_deref();
        post.threads = Some(&threads);
        let posted = self
            .posts
            .post_as(project_id, &connection.auth, &post)
            .await;
        let Some(message) = posted.threads.first() else {
            return Ok(());
        };
        let mut data = data.clone();
        if message.is_thread_gone {
            if let Some(data) = data.as_object_mut() {
                data.remove("parentMessageId");
            }
        }
        save(&self.pool, kept, &message.thread_id, &hash, &data).await
    }

    /// Draws a record's Created cards again, as the record is now: the state it is in, who is on
    /// it, and its buttons. Cards from before a server kept what they say keep theirs.
    pub(crate) async fn refresh_card(&self, record: &WorkspaceRecord) -> Result<(), Unread> {
        let (Some(key), Ok(project_id)) = (
            announcement_key(record),
            Uuid::try_parse(&record.project_id),
        ) else {
            return Ok(());
        };
        let _lock = self
            .lock_for_project_or_again(&record.project_id, &key)
            .await?;
        let kept: Vec<Kept> = find(&self.pool, project_id, &key, None)
            .await?
            .into_iter()
            .filter(|card| !blocks_of(card.data.get("leadBlocks")).is_empty())
            .collect();
        if kept.is_empty() {
            return Ok(());
        }
        let state = card::read_state(&self.pool, record).await;
        let Some(state) = state.map_err(Unread::of(RECORD))? else {
            return Ok(());
        };
        let lines =
            card_lines::read(&self.pool, &self.service, &self.public_base_url, record).await;
        let connections = self.connections(&record.project_id).await?;
        for card in &kept {
            let Some(connection) = connections
                .iter()
                .find(|connection| connection.workspace_type == card.workspace_type)
            else {
                continue;
            };
            let has_shown_state = CardState::from_json(card.data.get("cardState"))
                .name
                .is_some();
            let state = state.shown(has_shown_state);
            let mut blocks = blocks_of(card.data.get("leadBlocks"));
            blocks.extend(card::blocks(
                card.workspace_type,
                record,
                &state,
                &lines,
                &self.public_base_url,
            ));
            let mut data = card.data.clone();
            data["cardState"] = state.to_json(record.event_type);
            self.update_kept(project_id, connection, card, &blocks, None, &data)
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(channel_id: &str, data: Value) -> Kept {
        Kept {
            id: Uuid::nil(),
            workspace_type: WorkspaceType::Slack,
            is_chat: false,
            channel_id: channel_id.to_string(),
            team_id: None,
            message_id: "1.1".to_string(),
            content_hash: String::new(),
            data,
        }
    }

    #[test]
    fn a_record_s_messages_are_kept_under_node_s_keys() {
        let record = |kind| WorkspaceRecord::new("p", kind, "AB-1");
        let incident = record(WorkspaceEventType::Incident);
        assert_eq!(
            announcement_key(&incident).as_deref(),
            Some("RecordAnnouncement:incident:ab-1")
        );
        assert_eq!(
            topic_key(&record(WorkspaceEventType::AlertEpisode)).as_deref(),
            Some("ChannelTopic:alert-episode:ab-1")
        );
        assert_eq!(announcement_key(&record(WorkspaceEventType::Monitor)), None);
    }

    #[test]
    fn what_a_message_opens_with_is_kept_as_node_keeps_it() {
        let lead = [PostBlock::Markdown("**Created**".to_string())];
        assert_eq!(
            blocks_json(&lead),
            json!([{ "_type": "WorkspacePayloadMarkdown", "text": "**Created**" }])
        );
        assert_eq!(blocks_of(Some(&blocks_json(&lead))), lead);
        assert!(blocks_of(None).is_empty());
    }

    #[test]
    fn a_message_is_not_said_again_where_the_card_says_it() {
        let facts = |facts: &[&str]| json!({ "createdCardFacts": facts });
        let kept = [
            card("C1", facts(&["OwnerUser:a", "Role:r:a"])),
            card("C2", facts(&["OwnerUser:b"])),
            card("C3", json!({})),
        ];
        let of = |wanted: &[&str]| {
            let wanted: Vec<String> = wanted.iter().map(ToString::to_string).collect();
            coverage(&kept, &wanted)
        };
        assert_eq!(
            of(&["OwnerUser:a"]),
            Coverage {
                shown_in: vec![(WorkspaceType::Slack, "C1".to_string())],
                is_missing_somewhere: true,
            }
        );
        assert_eq!(of(&["OwnerUser:c"]).shown_in, []);
    }

    #[test]
    fn a_thread_hangs_from_the_card_or_from_what_took_its_place() {
        assert_eq!(card("C1", json!({})).thread_root(), Some("1.1"));
        assert_eq!(
            card("C1", json!({ "threadRootMessageId": "2.2" })).thread_root(),
            Some("2.2")
        );
    }

    #[test]
    fn many_texts_of_a_card_are_read_in_a_time_in_line_with_their_number() {
        let texts = ou_testkit::very_many_ids();
        let twice = [texts.as_slice(), &[texts[0].clone(), " ".to_string()]].concat();
        assert_eq!(strings(Some(&Value::from(twice))), texts);
    }
}
