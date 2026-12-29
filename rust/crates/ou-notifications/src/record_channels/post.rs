//! Posting a message about a record in its channels, and saying in Notification Logs how it went
//! (Node's `WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification`,
//! `sendWorkspaceMarkdownNotificationsTogether`, `logSendResponses` and
//! `archiveWorkspaceChannels`).

use std::collections::{HashMap, HashSet};

use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, DescriptionToPost, NewRecordPost, WaitingPosts,
    WorkspaceChannelsCreated, WorkspaceMention, WorkspaceMessage, WorkspaceMessageBlocks,
    WorkspaceMessageOfMany, WorkspaceMessagesOfMany, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel, WorkspaceType, WorkspaceUpdateKind,
};
use ou_runtime::again::until_it_works;
use serde_json::{json, Value};
use uuid::Uuid;

use super::card::{self, CardState};
use super::card_lines;
use super::destination::{Destination, DestinationKey, Place};
use super::held;
use super::lead::lead_with_author;
use super::live::{self, NewKept};
use super::log::{self, Action, Entry};
use super::notification_text::notification_text;
use super::owed::Owed;
use super::reads::{Connection, Reads, Unread, WAITING};
use super::rule::is_channel_of_rule;
use super::RecordChannels;
use crate::workspace_bot_posts::{BotPost, PostBlock, PostButton, PostedThread};
use crate::workspace_broken_state::{PayloadRule, PostOutcome};
use crate::workspace_message_time;
use crate::workspace_people::without_mentions;

/// What Notification Logs keep of a message: its words, with the people it mentions by their
/// names and its moments in UTC (`WorkspaceMentions.toLogText`, `WorkspaceMessageTime`).
pub(super) fn log_text(blocks: &[PostBlock], mentions: &[WorkspaceMention]) -> String {
    let said: Vec<&str> = blocks
        .iter()
        .filter_map(|block| match block {
            PostBlock::Markdown(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let said = said.join(" \n");
    workspace_message_time::to_plain_text(&without_mentions(said.trim(), mentions))
}

/// What a message says in a workspace, with as much of its record's description as `description`,
/// and whom it mentions there on purpose.
pub(super) fn own_words(
    message: &WorkspaceMessage,
    workspace: WorkspaceType,
    description: DescriptionToPost,
) -> (&str, &[WorkspaceMention]) {
    let own = message.markdown_by_workspace_type.iter();
    let Some((_, markdown)) = own.clone().find(|(of, _)| *of == workspace) else {
        return (message.markdown_with(description), &[]);
    };
    let mut mentions = message.mentions_by_workspace_type.iter();
    let mentions = mentions.find(|(of, _)| *of == workspace);
    (
        markdown,
        mentions.map_or(&[][..], |(_, mentions)| mentions.as_slice()),
    )
}

/// The appended blocks a message carries under its lead Markdown (`appendMessageBlocks`), as a
/// workspace draws them: Markdown sections, rows of buttons, and context notes targeting
/// `workspace`, in order.
pub(crate) fn appended_blocks_drawn_in(
    blocks: &[WorkspaceMessageBlocks],
    workspace: WorkspaceType,
) -> Vec<PostBlock> {
    blocks
        .iter()
        .filter_map(|block| match block {
            WorkspaceMessageBlocks::Markdown { text, workspaces } => {
                (workspaces.contains(&workspace) && !text.trim().is_empty())
                    .then(|| PostBlock::Markdown(text.clone()))
            }
            WorkspaceMessageBlocks::Context { text, workspaces } => {
                (workspaces.contains(&workspace) && !text.trim().is_empty())
                    .then(|| PostBlock::Context(text.clone()))
            }
            WorkspaceMessageBlocks::Buttons(buttons) => {
                let drawn: Vec<PostButton> = buttons
                    .iter()
                    .filter(|button| button.workspaces.contains(&workspace))
                    .map(|button| PostButton {
                        title: button.title.clone(),
                        action_id: button.action_id.clone(),
                        value: button.value.clone(),
                        url: button.url.clone(),
                        is_primary: button.is_primary,
                    })
                    .collect();
                (!drawn.is_empty()).then_some(PostBlock::Buttons(drawn))
            }
            _ => None,
        })
        .collect()
}

/// A place as the transport takes it: channels by name, channels by id, chats.
fn named(place: &Place) -> (Vec<String>, Vec<String>, Vec<String>) {
    match place {
        Place::ChannelName(name) => (vec![name.clone()], Vec::new(), Vec::new()),
        Place::ChannelId(id) => (Vec::new(), vec![id.clone()], Vec::new()),
        Place::Chat(id) => (Vec::new(), Vec::new(), vec![id.clone()]),
    }
}

/// A message kept in each place it is posted, to edit it later.
#[derive(Debug, Clone)]
pub(crate) struct LivePost<'a> {
    pub(crate) key: &'a str,
    pub(crate) blocks: &'a [PostBlock],
    /// The line its notification shows; its first words for none.
    pub(crate) text: Option<&'a str>,
    /// What is kept with it (`WorkspaceLiveMessageData`).
    pub(crate) data: Value,
}

/// What one channel is told about several records.
struct Told<'a> {
    connection: Connection,
    place: Destination,
    /// The rules whose channel it is, as the first record's rules read: how the post goes is
    /// written on them.
    rules: Vec<PayloadRule>,
    messages: Vec<&'a WorkspaceMessageOfMany>,
}

/// What is said in one message: in one place, by one author, of one kind.
type ToldKey<'a> = (DestinationKey, Option<&'a str>, Option<&'a str>, &'a str);

/// Whether a message may be said in one with others about other records (`maySayTogether`): one
/// that is only words, for wherever its record's updates go.
fn may_say_together(message: &WorkspaceMessage) -> bool {
    message.less_description.is_none()
        && message.markdown_by_workspace_type.is_empty()
        && message.mentions_by_workspace_type.is_empty()
        && message.blocks.is_empty()
        && message.keep_posts_as.is_none()
        && message.except_channel.is_none()
        && message
            .also_wanted_update_kinds
            .as_ref()
            .is_none_or(Vec::is_empty)
        && message
            .not_wanted_update_kinds
            .as_ref()
            .is_none_or(Vec::is_empty)
        && message.mentioning.is_none()
        && !message.only_record_channels
        && !message.announces_record
        && !message.broadcast_in_thread
}

impl RecordChannels {
    /// Posts as the project's bot, and writes in Notification Logs where it was posted and where
    /// it was refused: the messages posted. A message of its own: how its post went is written
    /// down on its connection and its rules (#12939).
    pub(crate) async fn send(
        &self,
        record: &WorkspaceRecord,
        connection: &Connection,
        post: &BotPost<'_>,
        author_user_id: Option<&str>,
    ) -> Vec<PostedThread> {
        let mut outcomes = Vec::new();
        let sent = self
            .send_part(record, connection, post, author_user_id, &mut outcomes)
            .await;
        self.record_posts(record, &outcomes).await;
        sent
    }

    /// [`Self::send`], as one post of a message of several: how it went is added to `outcomes`,
    /// for [`Self::record_posts`] once the message's every post is made.
    pub(crate) async fn send_part(
        &self,
        record: &WorkspaceRecord,
        connection: &Connection,
        post: &BotPost<'_>,
        author_user_id: Option<&str>,
        outcomes: &mut Vec<PostOutcome>,
    ) -> Vec<PostedThread> {
        self.send_part_with_rate_limit(record, connection, post, author_user_id, outcomes)
            .await
            .0
    }

    async fn send_part_with_rate_limit(
        &self,
        record: &WorkspaceRecord,
        connection: &Connection,
        post: &BotPost<'_>,
        author_user_id: Option<&str>,
        outcomes: &mut Vec<PostOutcome>,
    ) -> (Vec<PostedThread>, Option<std::time::Duration>) {
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return (Vec::new(), None);
        };
        let sent = self
            .posts
            .post_in_message(project_id, &connection.auth, post)
            .await;
        self.log_posts(record, post, author_user_id, &sent).await;
        outcomes.extend(sent.outcome.iter().cloned());
        (sent.threads, sent.retry_after)
    }

    /// Writes how the posts of one message about `record` went (`WorkspaceBrokenState
    /// .recordPosts`).
    pub(crate) async fn record_posts(&self, record: &WorkspaceRecord, outcomes: &[PostOutcome]) {
        if let Ok(project_id) = Uuid::try_parse(&record.project_id) {
            self.posts.record_posts(project_id, outcomes).await;
        }
    }

    async fn log_posts(
        &self,
        record: &WorkspaceRecord,
        post: &BotPost<'_>,
        author_user_id: Option<&str>,
        sent: &crate::workspace_bot_posts::BotPostResponse,
    ) {
        let said = log_text(post.blocks, post.mentions);
        for message in &sent.threads {
            let mut entry = Entry::new(
                record,
                post.workspace_type,
                Action::SendMessage,
                &message.channel_id,
                &message.channel_name,
            );
            entry.thread_id = Some(&message.thread_id);
            entry.message = Some(&said);
            entry.user_id = author_user_id;
            log::write(&self.pool, entry).await;
        }
        for refused in &sent.errors {
            tracing::warn!(
                record_id = %record.id,
                workspace = post.workspace_type.as_str(),
                channel = %refused.channel_name,
                reason = %refused.error,
                "a message about a record was not posted in a channel"
            );
            let mut entry = Entry::new(
                record,
                post.workspace_type,
                Action::SendMessage,
                &refused.channel_id,
                &refused.channel_name,
            );
            entry.message = Some(&said);
            entry.user_id = author_user_id;
            entry.error = Some(&refused.error);
            log::write(&self.pool, entry).await;
        }
    }

    /// Opens a new record's channels, posts its Created message in them and wherever its rules
    /// say, and says in the channels who could not be added to them: all of it, or for now nothing.
    /// On the last run of the record's follow-up job, Notification Logs say that the message was
    /// not sent.
    pub(crate) async fn announce(&self, new: &NewRecordPost<'_>) -> Result<(), Unread> {
        let announced = self.announce_now(new).await;
        if let (Err(why), Some(created), true) = (&announced, new.created, new.is_last_try) {
            self.note_not_sent(created, why).await;
        }
        announced
    }

    async fn announce_now(&self, new: &NewRecordPost<'_>) -> Result<(), Unread> {
        let record = new.record;
        let Some(reads) = self.read(record).await? else {
            return Ok(());
        };
        // An earlier run of the job posted it there, and could not write that it did.
        let told_already = self.where_announced(record).await?;
        let opened = match new.channels_named_from {
            Some(name) => self.open(&reads, name, new.is_private).await,
            None => WorkspaceChannelsCreated::default(),
        };
        let connections = reads.connections.clone();
        if let Some(created) = new.created {
            let now = match self.read(record).await {
                Ok(None) => return Ok(()),
                Ok(Some(now))
                    if opened.channels.is_empty() || now.facts.held_channels().is_some() =>
                {
                    now
                }
                Err(why) if opened.channels.is_empty() => return Err(why),
                // Its channels are open, and are not left without a word.
                _ => reads.with_channels(opened.channels),
            };
            self.post_read(&now, created, &told_already).await;
        }
        self.note_not_added(&connections, record, &opened.members_not_added)
            .await;
        Ok(())
    }

    /// Posts a message wherever its record's rules send it. While the record's Created card is not
    /// out yet, any other message waits for it, and is posted from the record's follow-up job. One
    /// that cannot be posted yet is left to a job, and what is said of the record then waits
    /// behind it.
    pub(crate) async fn post_message(
        &self,
        message: &WorkspaceMessage,
    ) -> Vec<WorkspacePostedMessage> {
        let owed = Owed::Message(Box::new(message.clone()));
        if !message.announces_record && self.waits_in_line(&owed).await {
            return Vec::new();
        }
        self.post_now(message, &[]).await.unwrap_or_else(|why| {
            self.owe(&owed, &why);
            Vec::new()
        })
    }

    /// Queues a message to be posted behind the saving request in strict per-record order
    /// (#21679). If the record still has a pending Created card or owed line, joins that DB job
    /// immediately; otherwise delivers on the per-record background queue.
    pub(crate) async fn post_message_soon(&self, message: &WorkspaceMessage) {
        let owed = Owed::Message(Box::new(message.clone()));
        if !message.announces_record && self.waits_in_line(&owed).await {
            return;
        }
        self.enqueue_record_task(
            &message.record,
            super::RecordTask::Post(Box::new(message.clone())),
        );
    }

    /// Does what waits in a job, in its order: for a new record, from then on every message about
    /// it is posted at once.
    pub(crate) async fn post_waiting(
        &self,
        waiting: WaitingPosts<'_>,
        is_last_try: bool,
    ) -> Result<(), Unread> {
        match waiting {
            WaitingPosts::OfNewRecord(record) => match record_created_follow_up_key(record) {
                Some(line) => self.do_line(&line, is_last_try).await,
                None => Ok(()),
            },
            WaitingPosts::Owed(line) => self.do_line(line, is_last_try).await,
        }
    }

    /// Posts a message that waited, but not where the card shows what it says.
    pub(super) async fn post_held(&self, message: &WorkspaceMessage) -> Result<(), Unread> {
        let shown = self
            .where_shown(&message.record, message.created_card_facts.as_deref())
            .await;
        if shown.is_missing_somewhere {
            self.refresh_card_soon(&message.record);
        }
        self.post_now(message, &shown.shown_in).await.map(|_| ())
    }

    /// Posts a message now, except in `shown_in`.
    async fn post_now(
        &self,
        message: &WorkspaceMessage,
        shown_in: &[(WorkspaceType, String)],
    ) -> Result<Vec<WorkspacePostedMessage>, Unread> {
        self.post_retry(message, shown_in, 0).await
    }

    /// Posts a message deferred after a workspace `429 Retry-After` window (#21685), skipping
    /// channels already delivered (`shown_in`) and capping chained deferrals.
    pub(super) async fn post_retry(
        &self,
        message: &WorkspaceMessage,
        shown_in: &[(WorkspaceType, String)],
        retries: u32,
    ) -> Result<Vec<WorkspacePostedMessage>, Unread> {
        match self.read(&message.record).await? {
            Some(reads) => {
                self.post_read_with_retries(&reads, message, shown_in, retries)
                    .await
            }
            None => Ok(Vec::new()),
        }
    }

    /// Posts a message, by what was read of its record, except in `shown_in`.
    async fn post_read(
        &self,
        reads: &Reads,
        message: &WorkspaceMessage,
        shown_in: &[(WorkspaceType, String)],
    ) -> Vec<WorkspacePostedMessage> {
        self.post_read_with_retries(reads, message, shown_in, 0)
            .await
            .unwrap_or_default()
    }

    async fn post_read_with_retries(
        &self,
        reads: &Reads,
        message: &WorkspaceMessage,
        shown_in: &[(WorkspaceType, String)],
        retries: u32,
    ) -> Result<Vec<WorkspacePostedMessage>, Unread> {
        const MAX_RATE_LIMIT_DEFERRALS: u32 = 6;
        let record = &message.record;
        let mut channels = reads.facts.channels().to_vec();
        channels.extend(self.open_for_rules_that_now_match(reads).await);
        let destinations = reads.destinations(message, &channels);
        if destinations.is_empty() {
            return Ok(Vec::new());
        }
        let card = if message
            .blocks
            .contains(&WorkspaceMessageBlocks::CreatedCard)
        {
            let lines =
                card_lines::read(&self.pool, &self.service, &self.public_base_url, record).await;
            let state = until_it_works("reading the state a record is in for its card", || {
                card::read_state(&self.pool, record)
            });
            let state = match state.await {
                Ok(state) => state.unwrap_or_default(),
                Err(error) => {
                    tracing::error!(
                        record_id = %record.id,
                        error = %error,
                        "the state a record is in could not be read for its card"
                    );
                    CardState::default()
                }
            };
            // Its text names the state it was created in.
            Some((state.shown(false), lines))
        } else {
            None
        };
        let kept_key = message.keep_posts_as.clone().or_else(|| {
            message
                .announces_record
                .then(|| live::announcement_key(record))
                .flatten()
        });
        let mut posted = Vec::new();
        // How each post went, written down once the message's every post is made (#12939).
        let mut outcomes: Vec<PostOutcome> = Vec::new();
        let mut deferred_wait: Option<std::time::Duration> = None;
        for connection in &reads.connections {
            let workspace = connection.workspace_type;
            let here: Vec<&Destination> = destinations
                .iter()
                .filter(|place| place.workspace_type == workspace)
                .collect();
            if here.is_empty() {
                continue;
            }
            let author = self.author_of(message, connection).await;
            let mut below = card.as_ref().map_or_else(Vec::new, |(state, lines)| {
                card::blocks(workspace, record, state, lines, &self.public_base_url)
            });
            below.extend(appended_blocks_drawn_in(&message.blocks, workspace));
            let threads = if here.iter().any(|place| place.in_thread) {
                self.thread_roots(record, workspace).await
            } else {
                HashMap::new()
            };
            let mut except: Vec<String> = shown_in
                .iter()
                .filter(|(of, _)| *of == workspace)
                .map(|(_, channel_id)| channel_id.clone())
                .collect();
            if let Some(skip) = message
                .except_channel
                .as_ref()
                .filter(|skip| skip.workspace_type == workspace)
            {
                except.push(skip.channel_id.clone());
            }
            for place in here {
                let (markdown, mentions) = own_words(message, workspace, place.description);
                let lead = [PostBlock::Markdown(lead_with_author(&author, markdown))];
                let blocks = [&lead[..], &below].concat();
                let text = message
                    .notification_text
                    .clone()
                    .or_else(|| notification_text(&lead));
                let (channel_names, channel_ids, chat_ids) = named(&place.place);
                let team_id = connection.team_to_post_in(place.team_id.as_deref());
                let rules = reads.payload_rules(place);
                let post = BotPost {
                    channel_names: &channel_names,
                    channel_ids: &channel_ids,
                    chat_ids: &chat_ids,
                    team_id: team_id.as_deref(),
                    text: text.as_deref(),
                    mentions,
                    threads: place.in_thread.then_some(&threads),
                    is_broadcast: place.broadcasts,
                    except_channel_ids: &except,
                    rules: &rules,
                    ..BotPost::new(workspace, &blocks)
                };
                let (sent, retry_after) = self
                    .send_part_with_rate_limit(
                        record,
                        connection,
                        &post,
                        message.author_user_id.as_deref(),
                        &mut outcomes,
                    )
                    .await;
                if let Some(wait) = retry_after {
                    deferred_wait = Some(match deferred_wait {
                        Some(existing) => existing.max(wait),
                        None => wait,
                    });
                }
                if place.in_thread {
                    self.keep_thread_roots(record, workspace, &threads, &sent)
                        .await;
                }
                if let (Some(key), Ok(project_id)) =
                    (&kept_key, Uuid::try_parse(&record.project_id))
                {
                    let facts = card
                        .as_ref()
                        .filter(|_| message.announces_record)
                        .map(|(_, lines)| lines.facts.as_slice());
                    self.keep_posts(project_id, key, &post, &lead, facts, &sent)
                        .await;
                }
                posted.extend(sent.iter().map(|message| {
                    let is_one = message.first_thread_id.is_none();
                    let mut posted = WorkspacePostedMessage::new(
                        workspace,
                        message.channel_id.clone(),
                        if is_one {
                            message.thread_id.as_str()
                        } else {
                            ""
                        },
                    );
                    posted.channel_name = Some(message.channel_name.clone());
                    posted.team_id = team_id.clone().or_else(|| message.team_id.clone());
                    posted.is_chat = !chat_ids.is_empty();
                    posted
                }));
            }
        }
        self.record_posts(record, &outcomes).await;
        if let Some(wait) = deferred_wait {
            let why = Unread::of("Slack")("rate limited (Retry-After)");
            if retries >= MAX_RATE_LIMIT_DEFERRALS {
                return Err(why);
            }
            let mut skip_channel_ids: Vec<(WorkspaceType, String)> = shown_in.to_vec();
            for done in &posted {
                let entry = (done.workspace_type, done.channel_id.clone());
                if !skip_channel_ids.contains(&entry) {
                    skip_channel_ids.push(entry);
                }
            }
            let retry_owed = Owed::RetryAfter {
                message: Box::new(message.clone()),
                skip_channel_ids,
                retries: retries + 1,
            };
            self.owe_after(&retry_owed, wait, &why);
        }
        Ok(posted)
    }

    /// Posts a message wherever a record's rules send updates of `kinds`, and keeps each post to
    /// edit it later: the channels and chats it was posted in. One that `is_key` is shown in the
    /// channel too where it is posted in a thread, as the rules say.
    pub(crate) async fn post_everywhere(
        &self,
        record: &WorkspaceRecord,
        kinds: &[WorkspaceUpdateKind],
        is_key: bool,
        told: &LivePost<'_>,
    ) -> Result<Vec<(WorkspaceType, String)>, Unread> {
        let Some(reads) = self.read(record).await? else {
            return Ok(Vec::new());
        };
        let mut message = WorkspaceMessage::new(record.clone(), "");
        message.update_kinds = Some(kinds.to_vec());
        message.broadcast_in_thread = is_key;
        let text = told
            .text
            .map(str::to_string)
            .or_else(|| notification_text(told.blocks));
        let mut posted_in = Vec::new();
        for place in reads.destinations(&message, reads.facts.channels()) {
            let Some(connection) = reads.connection(place.workspace_type) else {
                continue;
            };
            let (channel_names, channel_ids, chat_ids) = named(&place.place);
            let team_id = connection.team_to_post_in(place.team_id.as_deref());
            let threads = if place.in_thread {
                Some(self.thread_roots(record, place.workspace_type).await)
            } else {
                None
            };
            // Each place is a message of its own (`postAndKeep`).
            let rules = reads.payload_rules(&place);
            let post = BotPost {
                channel_names: &channel_names,
                channel_ids: &channel_ids,
                chat_ids: &chat_ids,
                team_id: team_id.as_deref(),
                text: text.as_deref(),
                threads: threads.as_ref(),
                is_broadcast: place.broadcasts,
                rules: &rules,
                ..BotPost::new(place.workspace_type, told.blocks)
            };
            posted_in.extend(self.post_and_keep(record, connection, &post, told).await);
        }
        Ok(posted_in)
    }

    /// Posts a message where `post` says, and keeps it there to edit it later (`postAndKeep`): the
    /// channels and chats it was posted in. One that cannot be edited is kept as well, for it not
    /// to be posted again.
    pub(crate) async fn post_and_keep(
        &self,
        record: &WorkspaceRecord,
        connection: &Connection,
        post: &BotPost<'_>,
        told: &LivePost<'_>,
    ) -> Vec<(WorkspaceType, String)> {
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return Vec::new();
        };
        let workspace_type = post.workspace_type;
        let sent = self.send(record, connection, post, None).await;
        if let Some(threads) = post.threads {
            self.keep_thread_roots(record, workspace_type, threads, &sent)
                .await;
        }
        let hash = live::content_hash(told.blocks);
        for message in &sent {
            let answers = post
                .threads
                .and_then(|threads| threads.get(&message.channel_id))
                .filter(|_| !message.is_thread_gone);
            let mut data = told.data.clone();
            if let Some(answered) = answers {
                data["parentMessageId"] = json!(answered);
            }
            // Posted in several parts, it has no one message to edit.
            let is_one = message.first_thread_id.is_none();
            let kept = NewKept {
                project_id,
                key: told.key,
                workspace_type,
                is_chat: post.chat_ids.contains(&message.channel_id),
                channel_id: &message.channel_id,
                channel_name: &message.channel_name,
                team_id: post.team_id.or(message.team_id.as_deref()),
                message_id: if is_one { &message.thread_id } else { "" },
                content_hash: &hash,
                data: &data,
            };
            let kept = until_it_works("keeping a message posted in a chat", || {
                live::insert(&self.pool, kept)
            });
            if let Err(error) = kept.await {
                tracing::error!(
                    %project_id,
                    error = %error,
                    "a workspace message was posted, but could not be kept to update it later"
                );
            }
        }
        sent.into_iter()
            .map(|message| (workspace_type, message.channel_id))
            .collect()
    }

    /// Posts messages about several records one change moved: a channel that hears of several of
    /// them is told in one message, which lists them.
    pub(crate) async fn post_messages_together(&self, told: &WorkspaceMessagesOfMany) {
        if let Some((rest, why)) = self.tell_together(told).await {
            self.owe(&Owed::Together(rest), &why);
        }
    }

    /// Where one of several messages goes now, and what was read of its record. None when it waits
    /// for its record's Created card, or is posted on its own.
    async fn places_of_one(
        &self,
        told: &WorkspaceMessagesOfMany,
        message: &WorkspaceMessage,
    ) -> Result<Option<(Reads, Vec<Destination>)>, Unread> {
        if !may_say_together(message) {
            self.post_message(message).await;
            return Ok(None);
        }
        let waits = if told.skips_records_not_announced {
            held::is_waiting(&self.pool, &message.record).await
        } else {
            held::keep(&self.pool, message).await
        };
        if waits.map_err(Unread::of(WAITING))? {
            return Ok(None);
        }
        let Some(reads) = self.read(&message.record).await? else {
            return Ok(None);
        };
        let mut channels = reads.facts.channels().to_vec();
        if !told.shared_channels_only {
            channels.extend(self.open_for_rules_that_now_match(&reads).await);
        }
        let places = reads.destinations(message, &channels);
        Ok(Some((reads, places)))
    }

    /// [`Self::post_messages_together`], as far as it can be done now: the messages that cannot be
    /// posted yet, and why; none when all of them were.
    pub(super) async fn tell_together(
        &self,
        told: &WorkspaceMessagesOfMany,
    ) -> Option<(WorkspaceMessagesOfMany, Unread)> {
        let heard = match &told.except_where_heard {
            Some((record, kinds)) => match self.where_heard(record, kinds).await {
                Ok(heard) => heard,
                Err(why) => return Some((told.clone(), why)),
            },
            None => HashSet::new(),
        };
        let mut channels_told: Vec<(ToldKey<'_>, Told<'_>)> = Vec::new();
        let mut not_yet: Option<(Vec<WorkspaceMessageOfMany>, Unread)> = None;
        for one in &told.messages {
            let message = &one.message;
            let (reads, places) = match self.places_of_one(told, message).await {
                Ok(Some(found)) => found,
                Ok(None) => continue,
                Err(why) => {
                    let (messages, _) = not_yet.get_or_insert_with(|| (Vec::new(), why));
                    messages.push(one.clone());
                    continue;
                }
            };
            for place in places {
                let is_left_out = told.shared_channels_only && place.is_of_record()
                    || heard.contains(&place.key());
                let Some(connection) = reads
                    .connection(place.workspace_type)
                    .filter(|_| !is_left_out)
                else {
                    continue;
                };
                let key = (
                    place.key(),
                    message.author_user_id.as_deref(),
                    message.author_api_key_name.as_deref(),
                    one.say_together_as.as_str(),
                );
                match channels_told.iter_mut().find(|(known, _)| *known == key) {
                    Some((_, channel)) => channel.messages.push(one),
                    None => channels_told.push((
                        key,
                        Told {
                            connection: connection.clone(),
                            rules: reads.payload_rules(&place),
                            place,
                            messages: vec![one],
                        },
                    )),
                }
            }
        }
        // One message, whose posts are written down once every channel was told (#12939).
        let mut outcomes: Vec<(Uuid, PostOutcome)> = Vec::new();
        for (_, channel) in channels_told {
            self.tell_of_many(&channel, &mut outcomes).await;
        }
        let mut projects: Vec<Uuid> = Vec::new();
        for (project_id, _) in &outcomes {
            if !projects.contains(project_id) {
                projects.push(*project_id);
            }
        }
        for project_id in projects {
            let of_project: Vec<PostOutcome> = outcomes
                .iter()
                .filter(|(of, _)| *of == project_id)
                .map(|(_, outcome)| outcome.clone())
                .collect();
            self.posts.record_posts(project_id, &of_project).await;
        }
        let (messages, why) = not_yet?;
        let rest = WorkspaceMessagesOfMany {
            messages,
            ..told.clone()
        };
        Some((rest, why))
    }

    /// Where a message about a record, an update of `kinds`, goes.
    async fn where_heard(
        &self,
        record: &WorkspaceRecord,
        kinds: &[WorkspaceUpdateKind],
    ) -> Result<HashSet<DestinationKey>, Unread> {
        let Some(reads) = self.read(record).await? else {
            return Ok(HashSet::new());
        };
        let mut message = WorkspaceMessage::new(record.clone(), "");
        message.update_kinds = Some(kinds.to_vec());
        let places = reads.destinations(&message, reads.facts.channels());
        Ok(places.iter().map(Destination::key).collect())
    }

    /// Tells one channel what happened to the records it hears of; how the post went is added to
    /// `outcomes`, with its project.
    async fn tell_of_many(&self, told: &Told<'_>, outcomes: &mut Vec<(Uuid, PostOutcome)>) {
        let Told {
            connection,
            place,
            rules,
            messages,
        } = told;
        let Some(first) = messages.first() else {
            return;
        };
        let record = &first.message.record;
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return;
        };
        let is_one = messages.len() == 1;
        let author = self.author_of(&first.message, connection).await;
        let blocks = [PostBlock::Markdown(lead_with_author(
            &author,
            &if is_one {
                first.message.markdown.clone()
            } else {
                WorkspaceMessageOfMany::markdown_of(messages)
            },
        ))];
        let text = first
            .message
            .notification_text
            .clone()
            .filter(|_| is_one)
            .or_else(|| notification_text(&blocks));
        let (channel_names, channel_ids, chat_ids) = named(&place.place);
        // Said of several records, it is in no one's thread.
        let threads = if is_one && place.in_thread {
            Some(self.thread_roots(record, place.workspace_type).await)
        } else {
            None
        };
        let team_id = connection.team_to_post_in(place.team_id.as_deref());
        let post = BotPost {
            channel_names: &channel_names,
            channel_ids: &channel_ids,
            chat_ids: &chat_ids,
            team_id: team_id.as_deref(),
            text: text.as_deref(),
            threads: threads.as_ref(),
            rules,
            ..BotPost::new(place.workspace_type, &blocks)
        };
        let sent = self
            .posts
            .post_in_message(project_id, &connection.auth, &post)
            .await;
        outcomes.extend(
            sent.outcome
                .iter()
                .cloned()
                .map(|outcome| (project_id, outcome)),
        );
        for one in messages {
            let message = &one.message;
            self.log_posts(
                &message.record,
                &post,
                message.author_user_id.as_deref(),
                &sent,
            )
            .await;
        }
        if let Some(threads) = &threads {
            self.keep_thread_roots(record, place.workspace_type, threads, &sent.threads)
                .await;
        }
    }

    /// Posts `markdown` in channels just opened for a record, with the record's buttons.
    pub(crate) async fn post_in_new_channels(
        &self,
        reads: &Reads,
        channels: &[WorkspaceRecordChannel],
        markdown: &str,
    ) {
        let record = &reads.record;
        let state = card::read_state(&self.pool, record)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
            .shown(false);
        // One message in every channel, written down once each was posted in (#12939).
        let mut outcomes: Vec<PostOutcome> = Vec::new();
        for channel in channels {
            let Some(connection) = reads.connection(channel.workspace_type) else {
                continue;
            };
            let mut blocks = vec![PostBlock::Markdown(markdown.to_string())];
            blocks.extend(card::blocks(
                channel.workspace_type,
                record,
                &state,
                &card_lines::CardLines::default(),
                &self.public_base_url,
            ));
            let text = notification_text(&blocks);
            let channel_ids = [channel.id.clone()];
            let post = BotPost {
                channel_ids: &channel_ids,
                team_id: channel.team_id.as_deref(),
                text: text.as_deref(),
                ..BotPost::new(channel.workspace_type, &blocks)
            };
            self.send_part(record, connection, &post, None, &mut outcomes)
                .await;
        }
        self.record_posts(record, &outcomes).await;
    }

    /// Posts a record's last message in its channels that a rule archives once it is over, and
    /// archives them: after what still waits to be posted there, and by a job when it cannot be
    /// done yet. Waits for the archive (and any earlier queued posts for this record) to finish so
    /// callers such as monitor deletion never race ahead of channel archiving.
    pub(crate) async fn archive(&self, record: &WorkspaceRecord, markdown: &str) {
        let owed = Owed::Archive {
            record: record.clone(),
            markdown: markdown.to_string(),
        };
        if self.waits_in_line(&owed).await {
            return;
        }
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        self.enqueue_record_task(
            record,
            super::RecordTask::Archive {
                record: record.clone(),
                markdown: markdown.to_string(),
                done: done_tx,
            },
        );
        let _ = done_rx.await;
    }

    pub(super) async fn archive_now(
        &self,
        record: &WorkspaceRecord,
        markdown: &str,
    ) -> Result<(), Unread> {
        let Some(reads) = self.read(record).await? else {
            return Ok(());
        };
        for channel in reads.facts.channels() {
            let is_archived = reads.rules.iter().any(|rule| {
                rule.workspace_type == channel.workspace_type
                    && rule.archives_channel()
                    && is_channel_of_rule(channel, &rule.id)
            });
            let Some(connection) = reads
                .connection(channel.workspace_type)
                .filter(|_| is_archived)
            else {
                continue;
            };
            if channel.workspace_type == WorkspaceType::MicrosoftTeams {
                tracing::debug!(
                    record_id = %record.id,
                    "Microsoft Teams channels are archived by people"
                );
                continue;
            }
            if !markdown.trim().is_empty() {
                let blocks = [PostBlock::Markdown(markdown.to_string())];
                let text = notification_text(&blocks);
                let channel_ids = [channel.id.clone()];
                let post = BotPost {
                    channel_ids: &channel_ids,
                    team_id: channel.team_id.as_deref(),
                    text: text.as_deref(),
                    ..BotPost::new(channel.workspace_type, &blocks)
                };
                // Said as the channel is archived (`archiveChannels`): how it went is written
                // down nowhere.
                self.send_part(record, connection, &post, None, &mut Vec::new())
                    .await;
            }
            let archived = self
                .posts
                .archive_channel(channel.workspace_type, &connection.auth, &channel.id)
                .await;
            if let Err(reason) = archived {
                tracing::error!(
                    record_id = %record.id,
                    workspace = channel.workspace_type.as_str(),
                    channel = %channel.name,
                    %reason,
                    "a record's channel was not archived"
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::workspace_messaging::{WorkspaceButton, WorkspaceEventType};

    #[test]
    fn notification_logs_name_the_people_a_message_mentions() {
        let mention = WorkspaceMention {
            text: "<@U1>".to_string(),
            workspace_user_id: "U1".to_string(),
            name: "Ana".to_string(),
        };
        let blocks = [
            PostBlock::Markdown("<@U1> is on call.".to_string()),
            PostBlock::Context("small".to_string()),
            PostBlock::Markdown("Until 5 PM.".to_string()),
        ];
        assert_eq!(
            log_text(&blocks, &[mention]),
            "@Ana is on call. \nUntil 5 PM."
        );
        // A moment each reader would see in their own zone is kept in UTC.
        let moment = [PostBlock::Markdown(
            "Until {{TIME(2026-12-18T16:50:07Z)}}.".to_string(),
        )];
        assert_eq!(log_text(&moment, &[]), "Until 16:50 UTC.");
    }

    #[test]
    fn several_records_are_told_in_one_message_that_names_some_and_counts_the_rest() {
        let of = |number: usize| WorkspaceMessageOfMany {
            message: WorkspaceMessage::new(
                WorkspaceRecord::new("p", WorkspaceEventType::Incident, number.to_string()),
                "its own",
            ),
            say_together_as: "resolved".to_string(),
            heading: "✅ Changed the State of **{count} Incidents** to **Resolved**:".to_string(),
            line: format!("Incident {number}"),
        };
        let messages: Vec<WorkspaceMessageOfMany> = (1..=21).map(of).collect();
        let messages: Vec<&WorkspaceMessageOfMany> = messages.iter().collect();
        // Node's `getMarkdownOfMany`: the list starts on the line after the heading.
        assert_eq!(
            WorkspaceMessageOfMany::markdown_of(&messages[..2]),
            "✅ Changed the State of **2 Incidents** to **Resolved**:\n- Incident 1\n- Incident 2"
        );
        assert!(WorkspaceMessageOfMany::markdown_of(&messages)
            .ends_with("- Incident 20\n\n_And 1 more._"));
    }

    #[test]
    fn a_message_s_buttons_are_drawn_in_the_workspaces_they_name() {
        let button =
            |title: &str, url: Option<&str>, workspaces: &[WorkspaceType]| WorkspaceButton {
                title: title.to_string(),
                url: url.map(str::to_string),
                action_id: format!("{title}Action"),
                value: if url.is_some() { "" } else { "i1" }.to_string(),
                is_primary: url.is_some(),
                workspaces: workspaces.to_vec(),
            };
        let both = [WorkspaceType::Slack, WorkspaceType::MicrosoftTeams];
        let blocks = [
            WorkspaceMessageBlocks::CreatedCard,
            WorkspaceMessageBlocks::Buttons(vec![
                button("Join", Some("https://zoom.us/j/1"), &both),
                button("Note", None, &[WorkspaceType::Slack]),
                button("Teams", None, &[WorkspaceType::MicrosoftTeams]),
            ]),
        ];
        // Each row the message carries, as the workspace draws it.
        let rows = |workspace: WorkspaceType| -> Vec<Vec<PostButton>> {
            let drawn = appended_blocks_drawn_in(&blocks, workspace);
            let rows: Vec<Vec<PostButton>> = drawn
                .iter()
                .filter_map(|block| match block {
                    PostBlock::Buttons(buttons) => Some(buttons.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(rows.len(), drawn.len(), "{drawn:?}");
            rows
        };
        let titles = |workspace: WorkspaceType| -> Vec<Vec<String>> {
            rows(workspace)
                .into_iter()
                .map(|row| row.into_iter().map(|button| button.title).collect())
                .collect()
        };
        assert_eq!(titles(WorkspaceType::Slack), [["Join", "Note"]]);
        assert_eq!(titles(WorkspaceType::MicrosoftTeams), [["Join", "Teams"]]);
        // A workspace none of them is drawn in gets no row at all.
        assert!(titles(WorkspaceType::Mattermost).is_empty());
        assert_eq!(
            rows(WorkspaceType::Slack).concat(),
            [
                PostButton {
                    title: "Join".to_string(),
                    action_id: "JoinAction".to_string(),
                    value: String::new(),
                    url: Some("https://zoom.us/j/1".to_string()),
                    is_primary: true,
                },
                PostButton {
                    title: "Note".to_string(),
                    action_id: "NoteAction".to_string(),
                    value: "i1".to_string(),
                    url: None,
                    is_primary: false,
                },
            ]
        );
    }

    #[test]
    fn only_plain_messages_are_said_together() {
        let record = WorkspaceRecord::new("p", WorkspaceEventType::Alert, "a");
        let plain = WorkspaceMessage::new(record, "Added to an episode.");
        assert!(may_say_together(&plain));
        let mut announcement = plain.clone();
        announcement.announces_record = true;
        assert!(!may_say_together(&announcement));
        let mut own = plain;
        own.only_record_channels = true;
        assert!(!may_say_together(&own));
    }
}
