//! Posting a message as a project's bot in the Slack, Microsoft Teams, Mattermost or Matrix
//! channels it names - by their names, by their ids - or in Microsoft Teams chats, and what
//! became of it in each (Node's `WorkspaceUtil.postMessageToAllWorkspaceChannelsAsBot` and
//! each workspace's `sendMessage`).
//!
//! Every channel is answered for: the message posted in it, or why not - the channel not
//! found, the workspace's refusal in OneUptime's words ([`crate::workspace_refusal`]), a
//! project not connected or blocked - so a workspace summary, Send Test Now and Test Rule say
//! what happened rather than that something did not.
//!
//! - **Slack**: a channel is found by its name among those the bot can see (the connection's
//!   cached ones first), in the workspace named for a project connected to a whole Enterprise
//!   organization; the bot joins a public one it is not in; a message of more than 50 blocks
//!   goes out as several.
//! - **Microsoft Teams**: a channel is found by its name in its team with Microsoft Graph; the
//!   card is posted by the Bot Framework, once OneUptime's app is known - or may be - in the
//!   team, 40 blocks a card; a chat is one the app was added to.
//! - **Mattermost**: by handle, then by display name, in the team named, else the default team
//!   and the bot's other ones.
//! - **Matrix**: by room id, alias or name among the rooms the bot is in.
//!
//! What the bot does with a channel beside posting in it - opening one, inviting people, its
//! topic, editing a message, archiving it - is in [`channels`].

mod channels;

pub use channels::{ChannelRefused, ChannelTopic, MessageNotUpdated, MessagePlace, NewChannel};

use chrono::Utc;
use ou_db_pg::workspace_messaging::{WorkspaceMention, WorkspaceType};
use ou_db_pg::PgService;
use ou_delivery_ledger::{
    count_failed_before_send, count_not_sent, DeliveryChannel, DeliveryConfig, DeliveryDestination,
    DeliveryDispatch, DeliveryOutcome, DeliveryProvider,
};
use ou_http_kit::{trusting_process_roots, SsrfPolicy};
use ou_markdown::{
    fit_text_to_length, is_teams_inline_image_supported, neutralize_chat_control_sequences,
    ChatInlineImages, ChatMarkdownPiece, FeedMarkdown, MarkdownArg, MicrosoftTeamsMessageSize,
    SLACK_MAX_BLOCKS_PER_MESSAGE, TEAMS_MAX_IMAGES_PER_CARD, TEAMS_MAX_IMAGE_BYTES_PER_CARD,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{redirect, Client, Method};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use crate::blocked_projects::not_sent_reason;
use crate::custom_channel::webhook_ssrf_policy_from_process_env;
use crate::matrix_markdown::{matrix_content, MatrixPiece};
use crate::mattermost_text::message_text;
use crate::slack::{
    markdown_to_slack_mrkdwn, slack_blocks_of_long_message, BuiltSlackBlocks, SlackBlockInput,
    SlackButton, SlackClient, SlackError, SlackReply,
};
use crate::teams::{
    validate_graph_next_link, MicrosoftTeamsClient, MicrosoftTeamsCloud, TeamsError,
};
use crate::workspace_broken_state::{
    destination_of, record_posts, BrokenNotice, PayloadRule, PostOutcome, Refused,
};
use crate::workspace_connection::{read_project_auth, ProjectAuth};
use crate::workspace_post_refusal::{
    of_matrix, of_mattermost, of_microsoft_teams, of_microsoft_teams_words, of_slack, PostRefusal,
    SLACK_WORKSPACE_NOT_ADDED_ERROR,
};
use crate::workspace_refusal::{
    channel_not_found_reason, describe_matrix_refusal, describe_mattermost_refusal,
    describe_slack_error, describe_teams_error, microsoft_teams_family, workspace_display_name,
    MICROSOFT_TEAMS_REFUSALS,
};
use crate::workspace_user_groups::organization;
use crate::workspace_user_groups::teams::{
    installed_teams, MicrosoftTeamsTags, TeamsAppCredentials,
};

/// How many blocks of a message one Microsoft Teams card carries (`maxBlocksPerCard`).
const TEAMS_MAX_BLOCKS_PER_CARD: usize = 40;

/// The most one card is, as Teams counts it (`fitAdaptiveCard`'s budget).
const TEAMS_CARD_BUDGET_IN_BYTES: usize = 80 * 1024;

/// The most pages of a Microsoft Graph list read (`MICROSOFT_TEAMS_MAX_PAGES`).
const MICROSOFT_TEAMS_MAX_PAGES: usize = 500;

/// The most pages of Slack channels, or of a channel's members, read for one name (`maxPages`).
const SLACK_MAX_PAGES: usize = 500;

/// How many of a Mattermost team's channels are asked for at a time (`CHANNELS_PER_PAGE`).
const MATTERMOST_CHANNELS_PER_PAGE: usize = 200;

/// The most pages of them read (`MAX_CHANNEL_PAGES`).
const MATTERMOST_MAX_CHANNEL_PAGES: usize = 50;

/// The Microsoft Graph permission that tells whether the app is in a team
/// (`MICROSOFT_TEAMS_INSTALL_READ_PERMISSION`).
const MICROSOFT_TEAMS_INSTALL_READ_PERMISSION: &str = "TeamsAppInstallation.ReadForTeam.All";

/// The most of a Mattermost attachment's text a notification shows (`NOTIFICATION_TEXT_MAX_LENGTH`).
const MATTERMOST_NOTIFICATION_TEXT_MAX_LENGTH: usize = 300;

/// `encodeURIComponent`'s set.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

pub(crate) fn encode(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// A piece of a message (`WorkspaceMessageBlock`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostBlock {
    /// Its title (`WorkspacePayloadHeader`).
    Header(String),
    /// Markdown (`WorkspacePayloadMarkdown`).
    Markdown(String),
    /// Markdown in small, muted text (`WorkspacePayloadContext`).
    Context(String),
    /// Buttons, side by side (`WorkspacePayloadButtons`).
    Buttons(Vec<PostButton>),
    /// A line between two pieces (`WorkspacePayloadDivider`).
    Divider,
    /// The button a message asks for, which opens a page (`WorkspacePayloadButtons` with its
    /// one primary button).
    LinkButton {
        /// Its words.
        title: String,
        /// What the workspace names it by (`actionId`).
        action_id: String,
        /// The page it opens.
        url: String,
    },
}

/// A button under a message (`WorkspaceMessagePayloadButton`): it opens `url`, or asks this
/// server for `action_id` on `value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostButton {
    /// What it says.
    pub title: String,
    /// What a press of it asks for.
    pub action_id: String,
    /// What it asks for that about.
    pub value: String,
    /// The page it opens instead.
    pub url: Option<String>,
    /// Whether it is the next thing to press.
    pub is_primary: bool,
}

/// A message, and where it goes (`WorkspaceMessagePayload`).
#[derive(Debug, Clone, Copy)]
pub struct BotPost<'a> {
    /// The workspace.
    pub workspace_type: WorkspaceType,
    /// Channels by their names.
    pub channel_names: &'a [String],
    /// Channels by their ids.
    pub channel_ids: &'a [String],
    /// Microsoft Teams chats, by their ids.
    pub chat_ids: &'a [String],
    /// The team the channels are in: a Microsoft Teams team, a Mattermost team, or a
    /// workspace of a Slack Enterprise organization.
    pub team_id: Option<&'a str>,
    /// The message.
    pub blocks: &'a [PostBlock],
    /// What a notification shows of it.
    pub text: Option<&'a str>,
    /// The people its Markdown mentions, as the workspace spells each: anybody else a text names
    /// is told nothing, whatever a person typed in it.
    pub mentions: &'a [WorkspaceMention],
    /// The message it answers in a channel, by the channel's id: it is posted in that thread.
    pub threads: Option<&'a HashMap<String, String>>,
    /// Whether a post in a thread is shown in the channel too, where the workspace can.
    pub is_broadcast: bool,
    /// Channels it is not posted in, whatever names them.
    pub except_channel_ids: &'a [String],
    /// The notification rules whose channel this is - an existing channel two rules name is
    /// posted in once for both: how the post goes is written on them (#12939). None, no rule's.
    pub rules: &'a [PayloadRule],
}

impl<'a> BotPost<'a> {
    /// `blocks` in a workspace, nowhere yet.
    pub fn new(workspace_type: WorkspaceType, blocks: &'a [PostBlock]) -> Self {
        Self {
            workspace_type,
            channel_names: &[],
            channel_ids: &[],
            chat_ids: &[],
            team_id: None,
            blocks,
            text: None,
            mentions: &[],
            threads: None,
            is_broadcast: false,
            except_channel_ids: &[],
            rules: &[],
        }
    }

    /// The message it answers in a channel.
    fn thread_in(&self, channel_id: &str) -> Option<&'a str> {
        self.threads?.get(channel_id).map(String::as_str)
    }

    fn goes_to(&self, channel: &Channel) -> bool {
        !self.except_channel_ids.contains(&channel.id)
    }

    /// The channels it names, as the workspace's posting tries them (`countDestinations`):
    /// each name, each id but those it is not for, and - on Microsoft Teams, the one
    /// workspace that posts in chats - each chat.
    fn destination_count(&self) -> usize {
        let channel_ids = self
            .channel_ids
            .iter()
            .filter(|id| !self.except_channel_ids.contains(id))
            .count();
        let chat_ids = if self.workspace_type == WorkspaceType::MicrosoftTeams {
            self.chat_ids.len()
        } else {
            0
        };
        self.channel_names.len() + channel_ids + chat_ids
    }
}

/// The channel a post into a channel of `workspace_type` is counted on for OneUptime Health >
/// Delivery (`getDeliveryChannelOfWorkspace`).
fn delivery_channel_of(workspace_type: WorkspaceType) -> DeliveryChannel {
    match workspace_type {
        WorkspaceType::Slack => DeliveryChannel::Slack,
        WorkspaceType::MicrosoftTeams => DeliveryChannel::MicrosoftTeams,
        WorkspaceType::Mattermost => DeliveryChannel::Mattermost,
        WorkspaceType::Matrix => DeliveryChannel::Matrix,
    }
}

/// The workspace's own service, as `notification.send.count` names it
/// (`getDeliveryProviderOfWorkspace`).
fn delivery_provider_of(workspace_type: WorkspaceType) -> DeliveryProvider {
    match workspace_type {
        WorkspaceType::Slack => DeliveryProvider::Slack,
        WorkspaceType::MicrosoftTeams => DeliveryProvider::MicrosoftTeams,
        WorkspaceType::Mattermost => DeliveryProvider::Mattermost,
        WorkspaceType::Matrix => DeliveryProvider::Matrix,
    }
}

/// What every post into a channel of `workspace_type` is recorded with
/// (`WorkspaceDeliveryMetrics.getChannelPostStart`): posted into a channel as the project's own
/// bot, through its workspace connection, and never an on-call page.
fn channel_post_start(workspace_type: WorkspaceType) -> DeliveryDispatch {
    DeliveryDispatch::start(delivery_channel_of(workspace_type))
        .via(delivery_provider_of(workspace_type))
        .to_destination(DeliveryDestination::Channel)
        .on_settings(DeliveryConfig::Project)
}

/// The posts of one message into the channels it names (`WorkspaceChannelPosts`): each post into
/// a channel starts its [`DeliveryDispatch`] right before asking the workspace and ends it timed
/// (`notification.send.count` + `notification.send.duration`), while channels not found or
/// unreadable before posting and whole-message failures are counted untimed as failures before
/// send.
struct WorkspaceChannelPosts<'a> {
    workspace_type: WorkspaceType,
    destination_count: usize,
    except_channel_ids: &'a [String],
    recorded_count: usize,
}

impl<'a> WorkspaceChannelPosts<'a> {
    fn new(workspace_type: WorkspaceType, post: &'a BotPost<'a>) -> Self {
        Self {
            workspace_type,
            destination_count: post.destination_count(),
            except_channel_ids: post.except_channel_ids,
            recorded_count: 0,
        }
    }

    /// Starts timing one post into a channel or Teams chat (`WorkspaceChannelPosts.startPost`).
    fn start_post(&mut self) -> DeliveryDispatch {
        self.recorded_count += 1;
        channel_post_start(self.workspace_type)
    }

    /// Counts a channel that could not be found or read before any post request was made, with no
    /// duration (`WorkspaceChannelPosts.recordChannelNotFound`). A channel named by an id the
    /// message excludes (`except_channel_ids`) is skipped.
    fn record_channel_not_found(&mut self, channel_id: Option<&str>) {
        if let Some(id) = channel_id {
            if self.except_channel_ids.iter().any(|ex| ex == id) {
                return;
            }
        }
        self.recorded_count += 1;
        count_failed_before_send(channel_post_start(self.workspace_type), None);
    }

    /// Counts every remaining destination of a message that failed as a whole before every
    /// channel it names was tried (`WorkspaceChannelPosts.recordRestAsFailed`), with no duration.
    fn record_rest_as_failed(&mut self) {
        while self.recorded_count < self.destination_count {
            self.recorded_count += 1;
            count_failed_before_send(channel_post_start(self.workspace_type), None);
        }
    }

    /// Counts every destination of a blocked project's message as deliberately not sent, with no
    /// duration (`WorkspaceDeliveryMetrics.recordChannelPostsNotSent`).
    fn record_not_sent(workspace_type: WorkspaceType, post: &BotPost<'_>) {
        for _ in 0..post.destination_count() {
            count_not_sent(channel_post_start(workspace_type));
        }
    }
}

/// A message posted in a channel (`WorkspaceThread`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostedThread {
    /// The channel's id.
    pub channel_id: String,
    /// Its name.
    pub channel_name: String,
    /// The message: Slack's `ts`, Teams' activity, Mattermost's post, Matrix's event. The last
    /// part of one posted in several.
    pub thread_id: String,
    /// The first part of one posted in several.
    pub first_thread_id: Option<String>,
    /// The team the channel is in, when the workspace said.
    pub team_id: Option<String>,
    /// Whether the thread it answers was gone, and it was posted in the channel itself.
    pub is_thread_gone: bool,
}

/// A channel a message was not posted in, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPostError {
    /// The channel's id, once the workspace found it; empty before.
    pub channel_id: String,
    /// Its name, as the workspace gives it, else as the message names it.
    pub channel_name: String,
    /// Why, in words a person can act on.
    pub error: String,
    /// What the workspace's refusal says of the project's connection or of the channel, when it
    /// says either (#12939).
    pub refusal: Option<PostRefusal>,
}

/// What became of a message in a workspace (`WorkspaceSendMessageResponse`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotPostResponse {
    /// The messages posted.
    pub threads: Vec<PostedThread>,
    /// The channels not posted in.
    pub errors: Vec<ChannelPostError>,
    /// Why nothing was sent at all: a project blocked or not connected.
    pub not_sent_reason: Option<String>,
    /// How the post went, for the connection it was made with and the rules it was for: none
    /// when it was not made (`WorkspacePostOutcome`).
    pub(crate) outcome: Option<PostOutcome>,
}

/// Why a post was not made at all, in words a person can act on, and what the workspace's
/// refusal says of the connection or the channel - what Node's post threw.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NotPosted {
    reason: String,
    refusal: Option<PostRefusal>,
}

impl From<String> for NotPosted {
    fn from(reason: String) -> Self {
        Self {
            reason,
            refusal: None,
        }
    }
}

impl NotPosted {
    fn refused(reason: String, refusal: Option<PostRefusal>) -> Self {
        Self { reason, refusal }
    }
}

impl BotPostResponse {
    fn not_sent(reason: String) -> Self {
        Self {
            not_sent_reason: Some(reason),
            ..Self::default()
        }
    }

    /// What stopped a post as a whole, as its first destination's error.
    fn failed(post: &BotPost<'_>, error: String) -> Self {
        let id = post.channel_ids.first().or(post.chat_ids.first());
        let name = post
            .channel_ids
            .first()
            .or(post.channel_names.first())
            .or(post.chat_ids.first());
        let text = |text: Option<&String>| text.cloned().unwrap_or_default();
        let mut response = Self::default();
        response.error(&text(id), &text(name), error);
        response
    }

    fn error(&mut self, channel_id: &str, channel_name: &str, error: String) {
        self.refused(channel_id, channel_name, error, None);
    }

    /// A channel not posted in, with what the workspace's refusal says.
    fn refused(
        &mut self,
        channel_id: &str,
        channel_name: &str,
        error: String,
        refusal: Option<PostRefusal>,
    ) {
        self.errors.push(ChannelPostError {
            channel_id: channel_id.to_string(),
            channel_name: channel_name.to_string(),
            error,
            refusal,
        });
    }

    /// How a post made with `auth` went (`WorkspacePostOutcome`): what stopped it as a whole
    /// (`thrown`), then each channel's refusal, with the channel each was for.
    fn outcome_of(
        &self,
        post: &BotPost<'_>,
        auth: &ProjectAuth,
        thrown: Option<&PostRefusal>,
    ) -> Option<PostOutcome> {
        let connection_id = auth.id?;
        let mut refusals: Vec<Refused> = Vec::new();
        if let Some(refusal) = thrown {
            let first = post
                .channel_names
                .first()
                .or(post.channel_ids.first())
                .or(post.chat_ids.first())
                .map_or("", String::as_str);
            refusals.push(Refused {
                refusal: refusal.clone(),
                destination: destination_of(post.workspace_type, first),
            });
        }
        for error in &self.errors {
            let Some(refusal) = &error.refusal else {
                continue;
            };
            let name = if error.channel_name.is_empty() {
                &error.channel_id
            } else {
                &error.channel_name
            };
            refusals.push(Refused {
                refusal: refusal.clone(),
                destination: destination_of(post.workspace_type, name),
            });
        }
        Some(PostOutcome {
            workspace_type: post.workspace_type,
            connection_id,
            connection_was_broken: auth.is_broken,
            rules: post.rules.to_vec(),
            refusals,
            is_posted: !self.threads.is_empty(),
        })
    }

    fn posted(&mut self, channel: &Channel, parts: &PostedParts, is_thread_gone: bool) {
        self.threads.push(PostedThread {
            channel_id: channel.id.clone(),
            channel_name: channel.name.clone(),
            thread_id: parts.last.clone(),
            first_thread_id: parts.first.clone().filter(|first| *first != parts.last),
            team_id: channel.team_id.clone(),
            is_thread_gone,
        });
    }
}

/// A card, with the images its text holds and with their alt text in their place.
struct TeamsCard {
    shown: Value,
    without_images: Value,
}

/// The conversation of a thread of a Microsoft Teams channel.
fn teams_thread_of(channel_id: &str, root: &str) -> String {
    format!("{channel_id};messageid={root}")
}

/// Whether Microsoft Teams has no such message any more (`isMessageGoneError`).
fn is_teams_message_gone(error: &TeamsError) -> bool {
    matches!(
        error,
        TeamsError::Api { status_code, code, .. }
            if *status_code == 404
                || matches!(code.as_deref(), Some("NotFound" | "ActivityNotFoundInConversation"))
    )
}

/// The messages one post went out as: one, or the parts of a long one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PostedParts {
    first: Option<String>,
    last: String,
}

impl PostedParts {
    fn add(&mut self, message_id: String) {
        if self.first.is_none() {
            self.first = Some(message_id.clone());
        }
        self.last = message_id;
    }
}

/// A channel of a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Channel {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The Slack workspace, the Microsoft Teams or the Mattermost team it is in, when known.
    pub(crate) team_id: Option<String>,
    /// Microsoft Teams' `standard`, `private` or `shared`, Mattermost's `O` or `P`.
    membership_type: Option<String>,
}

impl Channel {
    fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.to_string(),
            name: name.to_string(),
            team_id: None,
            membership_type: None,
        }
    }
}

/// Whether OneUptime's app is in a Microsoft Teams team, as far as can be told
/// (`MicrosoftTeamsAppInstallState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallState {
    Installed,
    NotInstalled,
    PermissionDenied,
    Unknown,
}

/// Why nothing is posted as the project's bot in a workspace
/// (`WorkspaceUtil.getCannotPostAsBotReason`): the project is not connected to it, or its
/// connection has nothing OneUptime can post with, which reconnecting gives it.
pub fn cannot_post_as_bot_reason(workspace_type: WorkspaceType, is_connected: bool) -> String {
    let workspace = workspace_display_name(workspace_type);
    if is_connected {
        format!("OneUptime cannot post in {workspace} with this project's connection. Please ask a Project Admin to reconnect {workspace} in Project Settings > Workspace > {workspace}.")
    } else {
        format!("This project is not connected to {workspace}. Please ask a Project Admin to connect {workspace} in Project Settings > Workspace > {workspace}.")
    }
}

/// A message as a Microsoft Teams card (`buildAdaptiveCardFromMessageBlocks`): its title, its
/// Markdown and its buttons under them; a divider is not drawn. A card over what Teams takes
/// has its longest texts cut to fit.
pub fn teams_card_of(blocks: &[PostBlock]) -> Value {
    teams_card(blocks, &[], false)
}

/// [`teams_card_of`], with who its text mentions, and the images its Markdown holds shown in it
/// or as their alt text.
fn teams_card(blocks: &[PostBlock], mentions: &[WorkspaceMention], shows_images: bool) -> Value {
    let text_block =
        |text: &str| json!({ "type": "TextBlock", "text": text, "wrap": true, "markdown": true });
    let mut body: Vec<Value> = Vec::new();
    let mut actions: Vec<Value> = Vec::new();
    let mut images = (0usize, 0usize);
    for block in blocks {
        match block {
            PostBlock::Header(text) => body.push(json!({
                "type": "TextBlock",
                "text": text,
                "size": "Large",
                "weight": "Bolder"
            })),
            PostBlock::Markdown(text) if shows_images => {
                for piece in ChatInlineImages::split(text).pieces {
                    match piece {
                        ChatMarkdownPiece::Markdown(text) => body.push(text_block(&text)),
                        ChatMarkdownPiece::Image(shown)
                            if is_teams_inline_image_supported(&shown.image)
                                && images.0 < TEAMS_MAX_IMAGES_PER_CARD
                                && images.1.saturating_add(shown.image.byte_length)
                                    <= TEAMS_MAX_IMAGE_BYTES_PER_CARD =>
                        {
                            images.0 += 1;
                            images.1 += shown.image.byte_length;
                            body.push(json!({
                                "type": "Image",
                                "url": shown.image.data_uri,
                                "altText": if shown.alt_text.is_empty() { "Image" } else { &shown.alt_text },
                                "msTeams": { "allowExpand": true }
                            }));
                        }
                        ChatMarkdownPiece::Image(shown) => {
                            if !shown.fallback_markdown.is_empty() {
                                body.push(text_block(&shown.fallback_markdown));
                            }
                        }
                    }
                }
            }
            PostBlock::Markdown(text) => body.push(text_block(&ChatInlineImages::to_text(text))),
            PostBlock::Context(text) => {
                let mut small = text_block(text);
                small["isSubtle"] = json!(true);
                small["size"] = json!("Small");
                small["spacing"] = json!("Medium");
                body.push(small);
            }
            PostBlock::Buttons(buttons) => actions.extend(buttons.iter().map(teams_action)),
            PostBlock::LinkButton { title, url, .. } => actions.push(json!({
                "type": "Action.OpenUrl",
                "title": title,
                "url": url,
                "style": "positive"
            })),
            PostBlock::Divider => {}
        }
    }
    let mut card = json!({
        "type": "AdaptiveCard",
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "version": "1.5",
        "body": body,
        "actions": actions
    });
    let entities = teams_mentions(&card, mentions);
    if !entities.is_empty() {
        card["msteams"] = json!({ "entities": entities });
    }
    MicrosoftTeamsMessageSize::fit_adaptive_card(&card, TEAMS_CARD_BUDGET_IN_BYTES)
}

/// A button of a card (`getButtonBlock`).
fn teams_action(button: &PostButton) -> Value {
    let mut action = match &button.url {
        Some(url) => json!({ "type": "Action.OpenUrl", "title": button.title, "url": url }),
        None => json!({
            "type": "Action.Submit",
            "title": button.title,
            "data": { "action": button.action_id, "actionValue": button.value }
        }),
    };
    if button.is_primary {
        action["style"] = json!("positive");
    }
    action
}

/// The people a card's texts mention, for Teams to tell them (`getMicrosoftTeamsEntities`).
fn teams_mentions(card: &Value, mentions: &[WorkspaceMention]) -> Vec<Value> {
    let mut entities: Vec<Value> = Vec::new();
    for mention in mentions {
        let is_said = card["body"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|element| {
                element["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(&mention.text))
            });
        let is_listed = entities.iter().any(|entity| entity["text"] == mention.text);
        if is_said && !is_listed {
            entities.push(json!({
                "type": "mention",
                "text": mention.text,
                "mentioned": { "id": mention.workspace_user_id, "name": mention.name }
            }));
        }
    }
    entities
}

/// A message as one Markdown text, for Mattermost (`MattermostUtil.toPost`). Its buttons are not
/// in it.
pub fn markdown_of(blocks: &[PostBlock]) -> String {
    blocks
        .iter()
        .map(|block| match block {
            PostBlock::Header(text) => {
                FeedMarkdown::template(&["#### ", ""], &[MarkdownArg::Text(text)]).into_string()
            }
            PostBlock::Markdown(text) | PostBlock::Context(text) => ChatInlineImages::to_text(text),
            PostBlock::Buttons(_) => String::new(),
            PostBlock::Divider => "---".to_string(),
            PostBlock::LinkButton { title, url, .. } => FeedMarkdown::template(
                &["[", "](", ")"],
                &[MarkdownArg::Text(title), MarkdownArg::Text(url)],
            )
            .into_string(),
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The pages a message's buttons open, with what each is titled.
fn links_of(blocks: &[PostBlock]) -> Vec<(&str, &str)> {
    blocks
        .iter()
        .filter_map(|block| match block {
            PostBlock::Buttons(buttons) => Some(buttons),
            _ => None,
        })
        .flatten()
        .filter_map(|button| Some((button.title.as_str(), button.url.as_deref()?)))
        .collect()
}

/// A message as a Mattermost post says it (`MattermostUtil.toPost`): its text, and its links in an
/// attachment under it.
fn mattermost_post(
    blocks: &[PostBlock],
    mentions: &[WorkspaceMention],
    text: Option<&str>,
) -> Value {
    let mut message = message_text(&markdown_of(blocks), mentions);
    if message.trim().is_empty() {
        message = message_text(text.unwrap_or_default(), &[]);
    }
    let mut post = json!({ "message": message });
    let links: Vec<String> = links_of(blocks)
        .into_iter()
        .map(|(title, url)| {
            FeedMarkdown::template(
                &["[", "](", ")"],
                &[MarkdownArg::Text(title), MarkdownArg::Text(url)],
            )
            .into_string()
        })
        .collect();
    if !links.is_empty() {
        post["props"] = json!({
            "attachments": [{
                "fallback": fit_text_to_length(
                    text.unwrap_or("OneUptime").trim(),
                    MATTERMOST_NOTIFICATION_TEXT_MAX_LENGTH,
                    "…",
                ),
                "text": message_text(&links.join(" · "), &[]),
            }]
        });
    }
    post
}

/// A message as a Matrix event says it (`MatrixUtil.toMatrixEventBody`).
fn matrix_message(
    blocks: &[PostBlock],
    mentions: &[WorkspaceMention],
    text: Option<&str>,
) -> Value {
    let pieces: Vec<MatrixPiece<'_>> = blocks
        .iter()
        .map(|block| match block {
            PostBlock::Header(text) => MatrixPiece::Header(text),
            PostBlock::Markdown(text) => MatrixPiece::Markdown(text),
            PostBlock::Context(text) => MatrixPiece::Markdown(text),
            PostBlock::Buttons(_) => MatrixPiece::Links(links_of(std::slice::from_ref(block))),
            PostBlock::LinkButton { title, url, .. } => {
                MatrixPiece::Links(vec![(title.as_str(), url.as_str())])
            }
            PostBlock::Divider => MatrixPiece::Divider,
        })
        .collect();
    matrix_content(&pieces, mentions, text)
}

/// Markdown with the words that tell a whole Slack channel something broken, whoever typed them:
/// only the people the message mentions on purpose are told (`neutralizeChatControlSequences`).
fn with_mentions_only(markdown: &str, mentions: &[WorkspaceMention]) -> String {
    let Some((mention, others)) = mentions.split_first() else {
        return neutralize_chat_control_sequences(markdown);
    };
    if mention.text.is_empty() {
        return with_mentions_only(markdown, others);
    }
    markdown
        .split(mention.text.as_str())
        .map(|between| with_mentions_only(between, others))
        .collect::<Vec<_>>()
        .join(&mention.text)
}

/// A message's blocks rendered as Slack Block Kit JSON (`buildSlackBlocks`), with no mentions.
pub fn slack_blocks_of(blocks: &[PostBlock]) -> Vec<Value> {
    let inputs = slack_inputs(blocks, &[]);
    crate::slack::build_slack_blocks(&inputs, &HashMap::new(), false).blocks
}

/// A message's blocks, as the Slack builder takes them.
fn slack_inputs(blocks: &[PostBlock], mentions: &[WorkspaceMention]) -> Vec<SlackBlockInput> {
    blocks
        .iter()
        .map(|block| match block {
            PostBlock::Header(text) => SlackBlockInput::Header(text.clone()),
            PostBlock::Markdown(text) => {
                SlackBlockInput::Markdown(with_mentions_only(text, mentions))
            }
            PostBlock::Context(text) => SlackBlockInput::Context(vec![markdown_to_slack_mrkdwn(
                &with_mentions_only(text, mentions),
            )]),
            PostBlock::Buttons(buttons) => SlackBlockInput::Buttons(
                buttons
                    .iter()
                    .map(|button| SlackButton {
                        title: button.title.clone(),
                        action_id: button.action_id.clone(),
                        value: Some(button.value.clone()),
                        url: button.url.clone(),
                        style: button.is_primary.then(|| "primary".to_string()),
                    })
                    .collect(),
            ),
            PostBlock::LinkButton {
                title,
                action_id,
                url,
            } => SlackBlockInput::Buttons(vec![SlackButton {
                title: title.clone(),
                action_id: action_id.clone(),
                value: Some(action_id.clone()),
                url: Some(url.clone()),
                style: Some("primary".to_string()),
            }]),
            PostBlock::Divider => SlackBlockInput::Divider,
        })
        .collect()
}

/// A Mattermost id: 26 lowercase letters and digits (`isMattermostId`).
fn is_mattermost_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// What a Mattermost channel's handle may be (`MattermostConnection.isChannelName`).
fn is_mattermost_channel_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
}

/// Why a call to a Mattermost or Matrix server failed: its status and the error it named, when it
/// answered, and the words a person reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerError {
    /// Its HTTP status; none when it did not answer, or was not called.
    pub(crate) status: Option<u16>,
    /// Mattermost's error id, Matrix's `errcode`.
    pub(crate) code: String,
    pub(crate) message: String,
}

impl ServerError {
    /// A call that had no answer, or was not made: why, in words a person can act on.
    fn unanswered(message: String) -> Self {
        Self {
            status: None,
            code: String::new(),
            message,
        }
    }

    /// Whether the server has no such post or event (`isMessageGoneError`).
    fn is_gone(&self) -> bool {
        self.status == Some(404) || self.code == "M_NOT_FOUND"
    }

    /// Whether the post a Mattermost post answers is gone (`isThreadRootNotFoundError`).
    fn is_thread_gone(&self) -> bool {
        self.is_gone()
            || matches!(
                self.code.as_str(),
                "api.post.create_post.root_id.app_error"
                    | "store.sql_post.get.app_error"
                    | "model.post.is_valid.root_id.app_error"
            )
    }
}

/// A project's Mattermost server, as its connection names it.
pub(crate) struct MattermostServer {
    pub(crate) url: String,
    pub(crate) token: String,
    team_id: Option<String>,
}

/// Posts messages as projects' bots.
#[derive(Clone)]
pub struct WorkspaceBotPosts {
    pool: PgPool,
    service: Arc<PgService>,
    slack: SlackClient,
    teams: MicrosoftTeamsClient,
    teams_app: TeamsAppCredentials,
    http: Client,
    ssrf_policy: SsrfPolicy,
    notice: BrokenNotice,
}

impl fmt::Debug for WorkspaceBotPosts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkspaceBotPosts")
            .field("slack", &self.slack.api_base_url)
            .field("teams_app", &self.teams_app)
            .finish_non_exhaustive()
    }
}

impl WorkspaceBotPosts {
    /// Posts with the connections of `pool`, read through `service`, which decrypts their
    /// tokens; with the Microsoft Teams cloud and app the process is configured with.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        let cloud =
            MicrosoftTeamsCloud::parse(std::env::var("MICROSOFT_TEAMS_CLOUD").ok().as_deref())
                .unwrap_or(MicrosoftTeamsCloud::Commercial);
        Self {
            pool,
            service,
            slack: SlackClient::default(),
            teams: MicrosoftTeamsClient::new(cloud, true),
            teams_app: TeamsAppCredentials::from_settings(|name| {
                std::env::var(name)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            }),
            http: trusting_process_roots(Client::builder())
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
            ssrf_policy: webhook_ssrf_policy_from_process_env(),
            notice: BrokenNotice::from_settings(|name| std::env::var(name).ok()),
        }
    }

    /// What tells a project's owners and admins that its connection stopped taking posts: the
    /// mail service, and the Dashboard the email links to.
    #[must_use]
    pub fn with_broken_notice(mut self, notice: BrokenNotice) -> Self {
        self.notice = notice;
        self
    }

    /// The Slack client posted through (a local fake in tests).
    #[must_use]
    pub fn with_slack_client(mut self, slack: SlackClient) -> Self {
        self.slack = slack;
        self
    }

    /// The Microsoft Teams client posted through.
    #[must_use]
    pub fn with_teams_client(mut self, teams: MicrosoftTeamsClient) -> Self {
        self.teams = teams;
        self
    }

    /// The Microsoft Teams app this server is configured with.
    #[must_use]
    pub fn with_teams_app(mut self, teams_app: TeamsAppCredentials) -> Self {
        self.teams_app = teams_app;
        self
    }

    /// Where a Mattermost or Matrix server a project names may be.
    #[must_use]
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = policy;
        self
    }

    /// The Slack client posted through.
    pub fn slack_client(&self) -> &SlackClient {
        &self.slack
    }

    /// The HTTP client the workspaces are called with: no redirect is followed.
    pub(crate) fn http(&self) -> &Client {
        &self.http
    }

    /// What reads and writes as OneUptime, decrypting the connections' tokens.
    pub(crate) fn service(&self) -> &Arc<PgService> {
        &self.service
    }

    /// The Microsoft Teams client posted through.
    pub fn teams_client(&self) -> &MicrosoftTeamsClient {
        &self.teams
    }

    /// Whether this server is configured with a Microsoft Teams app.
    pub fn has_teams_app(&self) -> bool {
        self.teams_app
            .client_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
    }

    /// Whether a master admin blocked the project (`BlockedProjectNotifications.isBlocked`);
    /// not blocked when that cannot be told.
    pub async fn is_project_blocked(&self, project_id: Uuid) -> bool {
        sqlx::query_scalar::<_, Option<bool>>(
            r#"SELECT "isBlocked" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .unwrap_or(false)
    }

    /// The project's connection to a workspace, its token decrypted.
    pub async fn project_auth(
        &self,
        project_id: Uuid,
        workspace_type: WorkspaceType,
    ) -> Result<Option<ProjectAuth>, String> {
        read_project_auth(
            &self.service,
            &project_id.to_string(),
            workspace_type.as_str(),
        )
        .await
        .map_err(|err| err.to_string())
    }

    /// Posts a message in each channel and chat it names, as the project's bot, and says what
    /// became of it in each. Never fails: what stops the message as a whole - the project's
    /// connection that cannot be read among them - is its first destination's error.
    pub async fn post(&self, project_id: Uuid, post: &BotPost<'_>) -> BotPostResponse {
        if self.is_project_blocked(project_id).await {
            // Posted in none of the channels it names: each is not sent
            // (`recordChannelPostsNotSent`).
            WorkspaceChannelPosts::record_not_sent(post.workspace_type, post);
            return BotPostResponse::not_sent(not_sent_reason("Workspace message"));
        }
        let auth = match self.project_auth(project_id, post.workspace_type).await {
            Ok(Some(auth)) => auth,
            Ok(None) => {
                return BotPostResponse::not_sent(cannot_post_as_bot_reason(
                    post.workspace_type,
                    false,
                ))
            }
            Err(err) => return BotPostResponse::failed(post, err),
        };
        self.post_as(project_id, &auth, post).await
    }

    /// [`Self::post`], through a connection already read, of a project that is not blocked: one
    /// message, whose post is written down on its connection and its rules.
    pub(crate) async fn post_as(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
    ) -> BotPostResponse {
        let response = self.post_in_message(project_id, auth, post).await;
        self.record_posts(project_id, response.outcome.as_slice())
            .await;
        response
    }

    /// Writes how the posts of one message went on the connections they were made with and the
    /// rules they were for (`WorkspaceBrokenState.recordPosts`, #12939): a refusal of the
    /// connection marks it - and its project's owners and admins are told once - a refusal of a
    /// channel marks the rules posting there, and a post that went out clears both. Never fails.
    pub(crate) async fn record_posts(&self, project_id: Uuid, posts: &[PostOutcome]) {
        record_posts(&self.pool, &self.service, &self.notice, project_id, posts).await;
    }

    /// [`Self::post_as`], as one post of a message of several: what it says of its connection and
    /// its rules is in its [`BotPostResponse::outcome`], for [`Self::record_posts`] to write once
    /// the message's every post is made.
    pub(crate) async fn post_in_message(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
    ) -> BotPostResponse {
        let has_bot = post.workspace_type != WorkspaceType::Slack
            || auth
                .misc_data
                .get("botUserId")
                .and_then(Value::as_str)
                .is_some_and(|bot| !bot.trim().is_empty());
        if !has_bot || auth.auth_token.trim().is_empty() {
            return BotPostResponse::not_sent(cannot_post_as_bot_reason(post.workspace_type, true));
        }
        let mut posts = WorkspaceChannelPosts::new(post.workspace_type, post);
        let posted = match post.workspace_type {
            WorkspaceType::Slack => self.post_in_slack(project_id, auth, post, &mut posts).await,
            WorkspaceType::MicrosoftTeams => {
                self.post_in_teams(project_id, auth, post, &mut posts).await
            }
            WorkspaceType::Mattermost => self.post_in_mattermost(auth, post, &mut posts).await,
            WorkspaceType::Matrix => self.post_in_matrix(auth, post, &mut posts).await,
        };
        // One post a channel, however many messages a long one is split into: each post made to
        // a channel was timed and ended above, each channel not found was counted untimed, and a
        // message that failed as a whole fails every remaining destination untimed
        // (`recordRestAsFailed`).
        let (mut response, thrown) = match posted {
            Ok(response) => (response, None),
            Err(not_posted) => {
                posts.record_rest_as_failed();
                (
                    BotPostResponse::failed(post, not_posted.reason),
                    not_posted.refusal,
                )
            }
        };
        response.outcome = response.outcome_of(post, auth, thrown.as_ref());
        response
    }

    /// Whether a channel of that name is there for the project's bot (`doesChannelExist`), or
    /// what the workspace answered when it could not say.
    pub async fn does_channel_exist(
        &self,
        project_id: Uuid,
        workspace_type: WorkspaceType,
        channel_name: &str,
        team_id: Option<&str>,
    ) -> Result<bool, String> {
        let Some(auth) = self.project_auth(project_id, workspace_type).await? else {
            return Err(cannot_post_as_bot_reason(workspace_type, false));
        };
        match workspace_type {
            WorkspaceType::Slack => self
                .find_slack_channel(project_id, &auth, channel_name, team_id, None)
                .await
                .map(|channel| channel.is_some())
                .map_err(|not_posted| not_posted.reason),
            WorkspaceType::MicrosoftTeams => {
                let Some(team_id) = team_id else {
                    return Err(
                        "teamId is required to get Microsoft Teams channel by name".to_string()
                    );
                };
                self.find_teams_channel(project_id, &auth, team_id, channel_name)
                    .await
                    .map(|channel| channel.is_some())
                    .map_err(|not_posted| not_posted.reason)
            }
            WorkspaceType::Mattermost => self
                .find_mattermost_channel(&mattermost_server(&auth)?, channel_name, team_id)
                .await
                .map(|channel| channel.is_some())
                .map_err(|err| err.message),
            WorkspaceType::Matrix => self
                .find_matrix_room(&auth, channel_name)
                .await
                .map(|room| room.is_some())
                .map_err(|err| err.message),
        }
    }

    // ---------------------------------------------------------------- Slack

    async fn post_in_slack(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
        posts: &mut WorkspaceChannelPosts<'_>,
    ) -> Result<BotPostResponse, NotPosted> {
        let token = auth.auth_token.as_str();
        let organization = organization::get_of_connection(
            &self.pool,
            &self.slack,
            project_id,
            &auth.workspace_project_id,
            token,
            &auth.misc_data,
            false,
        )
        .await;
        let mut response = BotPostResponse::default();
        let mut channels: Vec<Channel> = Vec::new();
        for channel_name in post.channel_names {
            let name = channel_name.strip_prefix('#').unwrap_or(channel_name);
            if let Some(reason) = slack_workspace_not_added_for(organization.as_ref(), post.team_id)
            {
                // The channel's, not the connection's: it works in the other workspaces.
                posts.record_channel_not_found(None);
                response.refused(
                    "",
                    name,
                    reason,
                    Some(PostRefusal::of_channel(SLACK_WORKSPACE_NOT_ADDED_ERROR)),
                );
                continue;
            }
            match self
                .find_slack_channel(project_id, auth, name, post.team_id, organization.as_ref())
                .await?
            {
                Some(channel) => channels.push(channel),
                // The rule's channel takes none of its posts (#12939).
                None => {
                    posts.record_channel_not_found(None);
                    response.refused(
                        "",
                        name,
                        channel_not_found_reason(WorkspaceType::Slack, name),
                        Some(PostRefusal::of_channel("channel_not_found")),
                    );
                }
            }
        }
        for channel_id in post.channel_ids {
            // A channel Slack will not name is posted in all the same, under its id.
            channels.push(
                match self.slack.conversations_info(token, channel_id).await {
                    Ok(info) => Channel::new(&info.id, &info.name),
                    Err(err) => {
                        tracing::debug!(error = %err, %channel_id, "Slack did not name a channel.");
                        Channel::new(channel_id, channel_id)
                    }
                },
            );
        }
        channels.retain(|channel| post.goes_to(channel));
        let inputs = slack_inputs(post.blocks, post.mentions);
        let without_images = slack_blocks_of_long_message(&inputs, &HashMap::new());
        let images = if channels.is_empty() {
            HashMap::new()
        } else {
            self.upload_slack_images(token, post.blocks).await
        };
        let blocks = if images.is_empty() {
            without_images.clone()
        } else {
            slack_blocks_of_long_message(&inputs, &images)
        };
        let bot_user_id = auth
            .misc_data
            .get("botUserId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        for channel in channels {
            let mut attempt = posts.start_post();
            match self
                .post_slack_blocks(token, bot_user_id, &channel, &blocks, &without_images, post)
                .await
            {
                Ok((channel_id, parts, is_thread_gone)) => {
                    attempt.end(DeliveryOutcome::Sent);
                    let posted_in = Channel {
                        id: channel_id,
                        ..channel
                    };
                    response.posted(&posted_in, &parts, is_thread_gone);
                }
                Err(err) => {
                    attempt.end(DeliveryOutcome::Failed);
                    let team_id = channel.team_id.as_deref().or(post.team_id);
                    let is_not_added = matches!(
                        &err,
                        SlackError::Api { code, .. } if code == SLACK_WORKSPACE_NOT_ADDED_ERROR
                    );
                    let reason = is_not_added
                        .then(|| {
                            organization
                                .as_ref()
                                .and_then(|org| organization_not_added_message_for(org, team_id?))
                        })
                        .flatten()
                        .unwrap_or_else(|| describe_slack_error(&err));
                    response.refused(&channel.id, &channel.name, reason, of_slack(&err));
                }
            }
        }
        Ok(response)
    }

    /// Gives Slack the images a message's Markdown holds, for its blocks to show: the file of each,
    /// by its data. One Slack does not take is its alt text.
    async fn upload_slack_images(
        &self,
        token: &str,
        blocks: &[PostBlock],
    ) -> HashMap<String, String> {
        let images: Vec<ChatMarkdownPiece> = blocks
            .iter()
            .filter_map(|block| match block {
                PostBlock::Markdown(text) => Some(ChatInlineImages::split(text).pieces),
                _ => None,
            })
            .flatten()
            .filter(|piece| matches!(piece, ChatMarkdownPiece::Image(_)))
            .collect();
        if images.is_empty() {
            return HashMap::new();
        }
        let images: Vec<_> = images
            .iter()
            .filter_map(|piece| match piece {
                ChatMarkdownPiece::Image(shown) => Some((&shown.image, shown.alt_text.as_str())),
                ChatMarkdownPiece::Markdown(_) => None,
            })
            .collect();
        self.slack.upload_inline_images(token, &images).await
    }

    /// Posts blocks in a channel, joining it first when the bot is not in it: in one message,
    /// or in several of 50 blocks; in the thread the post answers there, or in the channel itself
    /// when that is gone. The channel Slack posted in, its messages, and whether the thread was
    /// gone.
    async fn post_slack_blocks(
        &self,
        token: &str,
        bot_user_id: &str,
        channel: &Channel,
        blocks: &[Value],
        without_images: &[Value],
        post: &BotPost<'_>,
    ) -> Result<(String, PostedParts, bool), SlackError> {
        if !self
            .is_in_slack_channel(token, &channel.id, bot_user_id)
            .await?
        {
            self.slack.conversations_join(token, &channel.id).await?;
        }
        let mut posted_in = channel.id.clone();
        let mut parts = PostedParts::default();
        let mut thread = post.thread_in(&channel.id);
        let mut is_thread_gone = false;
        let mut chunks: Vec<&[Value]> = blocks.chunks(SLACK_MAX_BLOCKS_PER_MESSAGE).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let is_one = chunks.len() == 1 && without_images.len() <= SLACK_MAX_BLOCKS_PER_MESSAGE;
        for (at, chunk) in chunks.into_iter().enumerate() {
            let built = BuiltSlackBlocks {
                blocks: chunk.to_vec(),
                blocks_without_images: if is_one { without_images } else { chunk }.to_vec(),
            };
            let reply = thread.map(|ts| SlackReply {
                ts,
                is_broadcast: post.is_broadcast && at == 0,
            });
            let posted = self
                .slack
                .chat_post(
                    token,
                    &channel.id,
                    post.text.unwrap_or_default(),
                    &built,
                    reply,
                )
                .await?;
            if posted.retried_without_thread {
                is_thread_gone = true;
                thread = None;
            }
            posted_in = posted.channel;
            parts.add(posted.ts);
        }
        Ok((posted_in, parts, is_thread_gone))
    }

    /// Whether somebody is in a Slack channel (`isUserInChannel`).
    async fn is_in_slack_channel(
        &self,
        token: &str,
        channel_id: &str,
        user_id: &str,
    ) -> Result<bool, SlackError> {
        let mut cursor: Option<String> = None;
        for _ in 0..SLACK_MAX_PAGES {
            let (members, next) = self
                .slack
                .conversations_members(token, channel_id, cursor.as_deref())
                .await?;
            if members.iter().any(|member| member == user_id) {
                return Ok(true);
            }
            match next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(false)
    }

    /// A Slack channel by its name (`getWorkspaceChannelByName`), returning any lookup error as text.
    pub(crate) async fn find_slack_channel_by_name(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        channel_name: &str,
        team_id: Option<&str>,
    ) -> Result<Option<Channel>, String> {
        self.find_slack_channel(project_id, auth, channel_name, team_id, None)
            .await
            .map_err(|err| err.reason)
    }

    /// A Slack channel by its name (`getWorkspaceChannelByName`): the one the connection
    /// keeps, else the first the bot can see by that name - in the workspace named, or in
    /// each, for a project connected to a whole Enterprise organization (refreshing stale
    /// workspaces from Slack first).
    async fn find_slack_channel(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        channel_name: &str,
        team_id: Option<&str>,
        known_organization: Option<&organization::OrganizationConnection>,
    ) -> Result<Option<Channel>, NotPosted> {
        let wanted = channel_name
            .strip_prefix('#')
            .unwrap_or(channel_name)
            .to_lowercase();
        let refreshed = match known_organization {
            Some(org) => Some(org.clone()),
            None => {
                organization::get_of_connection(
                    &self.pool,
                    &self.slack,
                    project_id,
                    &auth.workspace_project_id,
                    &auth.auth_token,
                    &auth.misc_data,
                    false,
                )
                .await
            }
        };
        if let Some(reason) = slack_workspace_not_added_for(refreshed.as_ref(), team_id) {
            return Err(NotPosted::refused(
                reason,
                Some(PostRefusal::of_channel(SLACK_WORKSPACE_NOT_ADDED_ERROR)),
            ));
        }
        if let Some(cached) = cached_slack_channel(&auth.misc_data, &wanted, team_id) {
            return Ok(Some(cached));
        }
        let organization = refreshed;
        let workspaces: Vec<Option<String>> = match (&organization, team_id) {
            (Some(_), Some(team_id)) => vec![Some(team_id.to_string())],
            (Some(organization), None) => organization::workspace_ids_to_search(organization, None)
                .into_iter()
                .map(Some)
                .collect(),
            (None, _) => vec![None],
        };
        for workspace in workspaces {
            let mut cursor: Option<String> = None;
            for _ in 0..SLACK_MAX_PAGES {
                let listed = self
                    .slack
                    .conversations_list_in(
                        &auth.auth_token,
                        "public_channel,private_channel",
                        workspace.as_deref(),
                        cursor.as_deref(),
                    )
                    .await;
                let (channels, next) = match listed {
                    Ok(page) => page,
                    // A workspace that does not answer is looked past to the next one.
                    Err(err) if organization.is_some() => {
                        tracing::warn!(error = %err, "A workspace of a Slack organization did not list its channels.");
                        break;
                    }
                    Err(err) => {
                        return Err(NotPosted::refused(
                            describe_slack_error(&err),
                            of_slack(&err),
                        ))
                    }
                };
                if let Some(found) = channels
                    .into_iter()
                    .find(|channel| channel.name.to_lowercase() == wanted)
                {
                    let mut channel = Channel::new(&found.id, &found.name);
                    channel.team_id = workspace;
                    return Ok(Some(channel));
                }
                match next {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
        }
        Ok(None)
    }

    // ------------------------------------------------------ Microsoft Teams

    async fn post_in_teams(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
        posts: &mut WorkspaceChannelPosts<'_>,
    ) -> Result<BotPostResponse, NotPosted> {
        let mut response = BotPostResponse::default();
        let mut channels: Vec<Channel> = Vec::new();
        let team_id = post.team_id.map(str::trim).filter(|id| !id.is_empty());
        for channel_name in post.channel_names {
            let Some(team_id) = team_id else {
                return Err("Team ID is required to resolve channel names."
                    .to_string()
                    .into());
            };
            match self
                .find_teams_channel(project_id, auth, team_id, channel_name)
                .await?
            {
                Some(channel) => channels.push(channel),
                // The rule's channel takes none of its posts (#12939).
                None => {
                    posts.record_channel_not_found(None);
                    response.refused(
                        "",
                        channel_name,
                        channel_not_found_reason(WorkspaceType::MicrosoftTeams, channel_name),
                        Some(PostRefusal::of_channel("ChannelNotFound")),
                    );
                }
            }
        }
        for channel_id in post.channel_ids {
            let Some(team_id) = team_id else {
                return Err("Team ID is required to resolve channel IDs."
                    .to_string()
                    .into());
            };
            channels.push(
                self.teams_channel_by_id(project_id, auth, team_id, channel_id)
                    .await,
            );
        }
        channels.retain(|channel| post.goes_to(channel));
        let chunks: Vec<&[PostBlock]> = if post.blocks.is_empty() {
            vec![&[]]
        } else {
            post.blocks.chunks(TEAMS_MAX_BLOCKS_PER_CARD).collect()
        };
        let cards: Vec<TeamsCard> = chunks
            .into_iter()
            .map(|blocks| TeamsCard {
                shown: teams_card(blocks, post.mentions, true),
                without_images: teams_card(blocks, post.mentions, false),
            })
            .collect();
        for channel in channels {
            let mut attempt = posts.start_post();
            let posted = self
                .post_cards_in_teams_channel(
                    project_id,
                    auth,
                    team_id.unwrap_or_default(),
                    &channel,
                    &cards,
                    post,
                )
                .await;
            match posted {
                Ok((parts, is_thread_gone)) => {
                    attempt.end(DeliveryOutcome::Sent);
                    response.posted(&channel, &parts, is_thread_gone);
                }
                Err(not_posted) => {
                    attempt.end(DeliveryOutcome::Failed);
                    response.refused(
                        &channel.id,
                        &channel.name,
                        not_posted.reason,
                        not_posted.refusal,
                    );
                }
            }
        }
        for chat_id in post.chat_ids {
            if post.except_channel_ids.contains(chat_id) {
                continue;
            }
            let name = chat_of(&auth.misc_data, chat_id)
                .and_then(|chat| chat.get("name"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(chat_id)
                .to_string();
            let mut attempt = posts.start_post();
            match self
                .post_cards_in_teams_chat(auth, chat_id, &cards, post.text)
                .await
            {
                Ok(parts) => {
                    attempt.end(DeliveryOutcome::Sent);
                    response.posted(&Channel::new(chat_id, &name), &parts, false);
                }
                Err(not_posted) => {
                    attempt.end(DeliveryOutcome::Failed);
                    response.refused(chat_id, &name, not_posted.reason, not_posted.refusal);
                }
            }
        }
        Ok(response)
    }

    /// A Microsoft Graph token for the project's tenant (`getValidAccessToken`).
    pub(crate) async fn graph_token(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
    ) -> Result<String, String> {
        self.teams_tags()
            .access_token(&auth.teams_connection(&project_id.to_string()))
            .await
            .map_err(|_| "Could not obtain valid access token for Microsoft Teams".to_string())
    }

    fn teams_tags(&self) -> MicrosoftTeamsTags {
        MicrosoftTeamsTags::new(
            self.http.clone(),
            self.teams.clone(),
            self.teams_app.clone(),
            Arc::clone(&self.service),
        )
    }

    /// One Microsoft Graph read: its answer, or its refusal.
    pub(crate) async fn graph_get(&self, url: &str, token: &str) -> Result<Value, TeamsError> {
        let response = self
            .http
            .get(url)
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .send()
            .await
            .map_err(|err| TeamsError::Transport(err.without_url().to_string()))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(body);
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: body
                .pointer("/error/code")
                .and_then(Value::as_str)
                .map(str::to_string),
            message: text,
        })
    }

    pub(crate) fn graph_url(&self, path: &str) -> String {
        format!("{}/v1.0{path}", self.teams.graph_origin())
    }

    /// The next page a Graph answer names, when it is on this cloud's Graph.
    fn next_graph_page(&self, answer: &Value) -> Option<String> {
        let next = answer
            .get("@odata.nextLink")
            .and_then(Value::as_str)
            .filter(|next| !next.is_empty())?;
        if next.starts_with(&format!("{}/", self.teams.graph_origin())) {
            return Some(next.to_string());
        }
        validate_graph_next_link(next, self.teams.cloud).ok()?;
        Some(next.to_string())
    }

    /// The teams of the project's tenant, as Microsoft Graph lists them now, kept on the
    /// project's connection for the next look (`MicrosoftTeamsUtil.refreshTeams`): each with
    /// its id and its name.
    pub async fn refresh_teams(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
    ) -> Result<Vec<(String, String)>, String> {
        let token = self.graph_token(project_id, auth).await?;
        let mut teams: Vec<(String, String)> = Vec::new();
        let mut next = Some(self.graph_url("/teams"));
        for _ in 0..MICROSOFT_TEAMS_MAX_PAGES {
            let Some(url) = next else {
                break;
            };
            let answer = self.graph_get(&url, &token).await.map_err(|err| {
                tracing::error!(error = %err, "Could not read the teams of a Microsoft Teams tenant.");
                "Failed to fetch teams from Microsoft Teams".to_string()
            })?;
            for team in answer
                .get("value")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = team
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    continue;
                };
                let name = team
                    .get("displayName")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .unwrap_or("Unnamed Team");
                if !teams.iter().any(|(known, _)| known == id) {
                    teams.push((id.to_string(), name.to_string()));
                }
            }
            next = self.next_graph_page(&answer);
        }
        let available: Map<String, Value> = teams
            .iter()
            .map(|(id, name)| (id.clone(), json!({ "id": id, "name": name })))
            .collect();
        // Only the teams are written, over whatever else the connection keeps by now.
        let kept = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = COALESCE("miscData", '{}'::jsonb) || jsonb_build_object('availableTeams', $2::jsonb)
               WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(Value::Object(available))
        .execute(&self.pool)
        .await;
        if let Err(err) = kept {
            tracing::error!(error = %err, "Could not keep the teams of a Microsoft Teams connection.");
        }
        Ok(teams)
    }

    /// A channel of a team by its name (`getWorkspaceChannelByName`).
    async fn find_teams_channel(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
        channel_name: &str,
    ) -> Result<Option<Channel>, NotPosted> {
        let token = self.graph_token(project_id, auth).await?;
        let wanted = channel_name.to_lowercase();
        let answer = self
            .graph_get(
                &self.graph_url(&format!("/teams/{}/channels", encode(team_id))),
                &token,
            )
            .await
            .map_err(|err| {
                NotPosted::refused(describe_teams_error(&err), of_microsoft_teams(&err, false))
            })?;
        Ok(answer
            .get("value")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|channel| {
                channel
                    .get("displayName")
                    .and_then(Value::as_str)
                    .is_some_and(|name| !name.is_empty() && name.to_lowercase() == wanted)
            })
            .map(|channel| teams_channel(channel, team_id)))
    }

    /// A channel of a team by its id (`getWorkspaceChannelFromChannelId`); one Graph does not
    /// name goes by its id.
    async fn teams_channel_by_id(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
        channel_id: &str,
    ) -> Channel {
        let answer = match self.graph_token(project_id, auth).await {
            Ok(token) => self
                .graph_get(
                    &self.graph_url(&format!(
                        "/teams/{}/channels/{}",
                        encode(team_id),
                        encode(channel_id)
                    )),
                    &token,
                )
                .await
                .map_err(|err| err.to_string()),
            Err(err) => Err(err),
        };
        match answer {
            Ok(answer) if answer.get("displayName").and_then(Value::as_str).is_some() => {
                let mut channel = teams_channel(&answer, team_id);
                channel.id = channel_id.to_string();
                channel
            }
            Ok(_) => Channel::new(channel_id, channel_id),
            Err(err) => {
                tracing::debug!(error = %err, %channel_id, "Microsoft Graph did not name a channel.");
                Channel::new(channel_id, channel_id)
            }
        }
    }

    /// Whether this deployment's app is in a team, as Microsoft Graph tells it
    /// (`isAppInstalledInTeam`): the app whose `externalId` is this deployment's client id.
    /// Only a list read to its end says it is not.
    async fn is_app_installed_in_team(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
    ) -> InstallState {
        let Some(client_id) = self.teams_app.client_id.as_deref().map(str::trim) else {
            return InstallState::Unknown;
        };
        let Ok(token) = self.graph_token(project_id, auth).await else {
            return InstallState::Unknown;
        };
        let mut next = Some(self.graph_url(&format!(
            "/teams/{}/installedApps?$expand=teamsApp",
            encode(team_id)
        )));
        for _ in 0..MICROSOFT_TEAMS_MAX_PAGES {
            let Some(url) = next else {
                return InstallState::NotInstalled;
            };
            let answer = match self.graph_get(&url, &token).await {
                Ok(answer) => answer,
                Err(err) => {
                    let is_denied = matches!(
                        &err,
                        TeamsError::Api { status_code, message, .. }
                            if *status_code == 403
                                || ["authorization_requestdenied", "accessdenied", "insufficient privileges"]
                                    .iter()
                                    .any(|words| message.to_lowercase().contains(words))
                    );
                    return if is_denied {
                        InstallState::PermissionDenied
                    } else {
                        InstallState::Unknown
                    };
                }
            };
            let is_here = answer
                .get("value")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|app| {
                    app.pointer("/teamsApp/externalId").and_then(Value::as_str) == Some(client_id)
                });
            if is_here {
                return InstallState::Installed;
            }
            next = self.next_graph_page(&answer);
            // A next page that is not Graph's is not followed: the app may be on it.
            if next.is_none()
                && answer
                    .get("@odata.nextLink")
                    .and_then(Value::as_str)
                    .is_some_and(|link| !link.is_empty())
            {
                return InstallState::Unknown;
            }
        }
        InstallState::Unknown
    }

    /// The Bot Framework token of this deployment's bot.
    pub(crate) async fn bot_token(&self) -> Result<String, TeamsError> {
        let app = &self.teams_app;
        let text = |value: &Option<String>| value.as_deref().unwrap_or_default().trim().to_string();
        self.teams
            .get_bot_access_token(
                app.bot_tenant(),
                &text(&app.client_id),
                &text(&app.client_secret),
            )
            .await
    }

    /// What a Teams post needs of the connection, or why it cannot be made
    /// (`sendAdaptiveCardToChannel`'s checks, in Node's order).
    fn assert_can_post_in_teams(&self, auth: &ProjectAuth) -> Result<(), String> {
        let has = |value: Option<&str>| value.is_some_and(|value| !value.trim().is_empty());
        if auth.misc_data.is_null() {
            return Err("Microsoft Teams integration not found for this project".to_string());
        }
        if !has(auth.misc_data.get("botId").and_then(Value::as_str)) {
            return Err("Bot ID not found in Microsoft Teams integration".to_string());
        }
        if !has(Some(&auth.workspace_project_id)) {
            return Err("Tenant ID not found in Microsoft Teams integration".to_string());
        }
        if !has(self.teams_app.client_id.as_deref()) {
            return Err("Microsoft Teams App Client ID not configured".to_string());
        }
        Ok(())
    }

    /// Posts the cards in a channel as the bot (`sendAdaptiveCardToChannel`), in the thread the
    /// post answers there, or in the channel itself when that is gone: their activities, and
    /// whether the thread was gone, or why Microsoft Teams did not take them.
    async fn post_cards_in_teams_channel(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
        channel: &Channel,
        cards: &[TeamsCard],
        post: &BotPost<'_>,
    ) -> Result<(PostedParts, bool), NotPosted> {
        // OneUptime's own words for a refusal, read as Microsoft's within them say it.
        let said = |reason: String| {
            let refusal = of_microsoft_teams_words(&reason);
            NotPosted::refused(reason, refusal)
        };
        self.assert_can_post_in_teams(auth)?;
        let membership = channel.membership_type.as_deref();
        if membership == Some("shared") {
            return Err(said(format!("\"{}\" is a shared channel, and Microsoft Teams does not allow bots to post in shared channels. Please pick a standard or private channel instead.", channel.name)));
        }
        let installed = installed_teams(&auth.misc_data)
            .into_iter()
            .find(|team| team.graph_team_id == team_id);
        let mut state = InstallState::Installed;
        if installed.is_none() {
            state = self
                .is_app_installed_in_team(project_id, auth, team_id)
                .await;
            if state == InstallState::NotInstalled {
                return Err(said(bot_not_in_team_message(&channel.name, membership)));
            }
        }
        let stored_url = installed
            .as_ref()
            .map(|team| team.service_url.as_str())
            .filter(|url| !url.is_empty());
        let thread = post.thread_in(&channel.id);
        let place = thread.map_or_else(
            || channel.id.clone(),
            |root| teams_thread_of(&channel.id, root),
        );
        let mut is_thread_gone = false;
        let mut sent = self.send_cards(stored_url, &place, cards, post.text).await;
        if thread.is_some() && sent.as_ref().is_err_and(is_teams_message_gone) {
            is_thread_gone = true;
            sent = self
                .send_cards(stored_url, &channel.id, cards, post.text)
                .await;
        }
        match sent {
            Ok(parts) => Ok((parts, is_thread_gone)),
            Err(err) => {
                let is_roster = matches!(
                    &err,
                    TeamsError::Api { status_code, message, .. }
                        if microsoft_teams_family(Some(*status_code), "", message)
                            == MICROSOFT_TEAMS_REFUSALS.first()
                );
                if !is_roster {
                    return Err(NotPosted::refused(
                        describe_teams_error(&err),
                        of_microsoft_teams(&err, true),
                    ));
                }
                // An install recorded here can be stale: asked again before it is worded.
                if installed.is_some() {
                    state = self
                        .is_app_installed_in_team(project_id, auth, team_id)
                        .await;
                }
                if state == InstallState::NotInstalled {
                    return Err(said(bot_not_in_team_message(&channel.name, membership)));
                }
                Err(said(roster_rejection_message(
                    &channel.name,
                    membership,
                    state,
                    &err,
                )))
            }
        }
    }

    /// Posts the cards in a chat OneUptime's app was added to (`sendAdaptiveCardToChat`).
    async fn post_cards_in_teams_chat(
        &self,
        auth: &ProjectAuth,
        chat_id: &str,
        cards: &[TeamsCard],
        text: Option<&str>,
    ) -> Result<PostedParts, NotPosted> {
        self.assert_can_post_in_teams(auth)?;
        let Some(chat) = chat_of(&auth.misc_data, chat_id) else {
            return Err("This chat is not connected to OneUptime. Please add the OneUptime app to the chat in Microsoft Teams and try again.".to_string().into());
        };
        let stored_url = chat
            .get("serviceUrl")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty());
        let conversation = chat
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .unwrap_or(chat_id);
        self.send_cards(stored_url, conversation, cards, text)
            .await
            .map_err(|err| {
                NotPosted::refused(describe_teams_error(&err), of_microsoft_teams(&err, true))
            })
    }

    /// Sends cards to a conversation, each with the images it shows, or with their alt text when
    /// Microsoft Teams does not take them (`sendCardShowingImagesIfTeamsTakesThem`).
    async fn send_cards(
        &self,
        stored_url: Option<&str>,
        conversation_id: &str,
        cards: &[TeamsCard],
        text: Option<&str>,
    ) -> Result<PostedParts, TeamsError> {
        let service_url = self.teams.service_url_of(stored_url)?;
        let token = self.bot_token().await?;
        let mut parts = PostedParts::default();
        for card in cards {
            let send = |card| {
                self.teams
                    .send_card(&service_url, conversation_id, &token, card, text)
            };
            let sent = match send(&card.shown).await {
                Err(err)
                    if card.shown != card.without_images && err.may_be_refused_for_images() =>
                {
                    send(&card.without_images).await
                }
                sent => sent,
            };
            parts.add(sent?);
        }
        Ok(parts)
    }

    // ----------------------------------------------------------- Mattermost

    /// One call to a project's Mattermost or Matrix server.
    pub(crate) async fn call_server(
        &self,
        workspace_type: WorkspaceType,
        method: Method,
        server_url: &str,
        path: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError> {
        let base = server_url.trim_end_matches('/');
        let refused = |message: String| ServerError {
            status: None,
            code: String::new(),
            message,
        };
        self.ssrf_policy
            .validate_url_and_ips(base, &[])
            .map_err(|err| refused(err.to_string()))?;
        let mut request = self
            .http
            .request(method, format!("{base}{path}"))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|err| {
            refused(format!(
                "The {} server did not answer: {}",
                workspace_display_name(workspace_type),
                err.without_url()
            ))
        })?;
        let status = response.status();
        let answer: Value = response.json().await.unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(answer);
        }
        let text = |key: &str| {
            answer
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                // The token is never said back, whatever the server echoes.
                .replace(token, "[REDACTED]")
        };
        let status = status.as_u16();
        let (code, message) = if workspace_type == WorkspaceType::Matrix {
            let code = text("errcode");
            let message = describe_matrix_refusal(Some(status), &code, &text("error"));
            (code, message)
        } else {
            let code = text("id");
            let message = describe_mattermost_refusal(Some(status), &code, &text("message"));
            (code, message)
        };
        Err(ServerError {
            status: Some(status),
            code,
            message,
        })
    }

    async fn post_in_mattermost(
        &self,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
        posts: &mut WorkspaceChannelPosts<'_>,
    ) -> Result<BotPostResponse, NotPosted> {
        let server = mattermost_server(auth)?;
        let mut response = BotPostResponse::default();
        let mut channels: Vec<Channel> = Vec::new();
        for name in post.channel_names {
            match self
                .find_mattermost_channel(&server, name, post.team_id)
                .await
            {
                Ok(Some(channel)) => channels.push(channel),
                // The rule's channel takes none of its posts (#13055), as Slack's (#12939).
                Ok(None) => {
                    posts.record_channel_not_found(None);
                    response.refused(
                        "",
                        name,
                        channel_not_found_reason(WorkspaceType::Mattermost, name),
                        Some(PostRefusal::of_channel("channel_not_found")),
                    );
                }
                Err(err) => {
                    posts.record_channel_not_found(None);
                    let refusal = of_mattermost(err.status, &err.code);
                    response.refused("", name, err.message, refusal);
                }
            }
        }
        for id in post.channel_ids {
            let read = self
                .call_server(
                    WorkspaceType::Mattermost,
                    Method::GET,
                    &server.url,
                    &format!("/api/v4/channels/{}", encode(id)),
                    &server.token,
                    None,
                )
                .await;
            match read.map(|channel| mattermost_channel(&channel)) {
                Ok(Some(channel)) => channels.push(channel),
                Ok(None) => {
                    posts.record_channel_not_found(Some(id));
                    response.error(
                        id,
                        id,
                        "Mattermost answered with a channel OneUptime could not read.".to_string(),
                    );
                }
                Err(err) => {
                    posts.record_channel_not_found(Some(id));
                    let refusal = of_mattermost(err.status, &err.code);
                    response.refused(id, id, err.message, refusal);
                }
            }
        }
        let message = mattermost_post(post.blocks, post.mentions, post.text);
        let mut posted_in: Vec<String> = Vec::new();
        for channel in channels {
            if !post.goes_to(&channel) || posted_in.contains(&channel.id) {
                continue;
            }
            posted_in.push(channel.id.clone());
            let mut attempt = posts.start_post();
            let thread = post.thread_in(&channel.id);
            let mut is_thread_gone = false;
            let mut posted = self
                .post_in_mattermost_channel(&server, &channel, &message, thread)
                .await;
            if thread.is_some() && posted.as_ref().is_err_and(ServerError::is_thread_gone) {
                is_thread_gone = true;
                posted = self
                    .post_in_mattermost_channel(&server, &channel, &message, None)
                    .await;
            }
            match posted {
                Ok(id) => {
                    attempt.end(DeliveryOutcome::Sent);
                    let mut parts = PostedParts::default();
                    parts.add(id);
                    response.posted(&channel, &parts, is_thread_gone);
                }
                Err(err) => {
                    attempt.end(DeliveryOutcome::Failed);
                    let refusal = of_mattermost(err.status, &err.code);
                    response.refused(&channel.id, &channel.name, err.message, refusal);
                }
            }
        }
        Ok(response)
    }

    /// Posts in a Mattermost channel, joining it first when it is a public one the bot is not in
    /// (`postInChannel`): the post.
    async fn post_in_mattermost_channel(
        &self,
        server: &MattermostServer,
        channel: &Channel,
        message: &Value,
        thread: Option<&str>,
    ) -> Result<String, ServerError> {
        let mut post = message.clone();
        post["channel_id"] = json!(channel.id);
        if let Some(thread) = thread.filter(|thread| is_mattermost_id(thread)) {
            post["root_id"] = json!(thread);
        }
        let send = || {
            self.call_server(
                WorkspaceType::Mattermost,
                Method::POST,
                &server.url,
                "/api/v4/posts",
                &server.token,
                Some(&post),
            )
        };
        let sent = match send().await {
            Err(mut err) if err.status == Some(403) => {
                if channel.membership_type.as_deref() != Some("O") {
                    err.message = format!("OneUptime's bot is not a member of the private Mattermost channel {}. Add the bot to the channel in Mattermost, then try again.", channel.name);
                    return Err(err);
                }
                self.join_mattermost_channel(server, &channel.id).await?;
                send().await?
            }
            sent => sent?,
        };
        sent.get("id")
            .and_then(Value::as_str)
            .filter(|id| is_mattermost_id(id))
            .map(str::to_string)
            .ok_or_else(|| ServerError {
                status: None,
                code: String::new(),
                message: "Mattermost answered with a post OneUptime could not read.".to_string(),
            })
    }

    /// Adds the bot itself to a public Mattermost channel (`joinChannel`).
    async fn join_mattermost_channel(
        &self,
        server: &MattermostServer,
        channel_id: &str,
    ) -> Result<(), ServerError> {
        let call = |method: Method, path: String, body: Option<Value>| async move {
            self.call_server(
                WorkspaceType::Mattermost,
                method,
                &server.url,
                &path,
                &server.token,
                body.as_ref(),
            )
            .await
        };
        let bot = call(Method::GET, "/api/v4/users/me".to_string(), None).await?;
        call(
            Method::POST,
            format!("/api/v4/channels/{}/members", encode(channel_id)),
            Some(json!({ "user_id": bot.get("id").and_then(Value::as_str).unwrap_or_default() })),
        )
        .await
        .map(|_| ())
    }

    /// The teams the bot is a member of, by id (`getTeamsOfBot`).
    async fn mattermost_teams_of_bot(
        &self,
        server: &MattermostServer,
    ) -> Result<Vec<String>, ServerError> {
        let teams = self
            .call_server(
                WorkspaceType::Mattermost,
                Method::GET,
                &server.url,
                "/api/v4/users/me/teams",
                &server.token,
                None,
            )
            .await?;
        Ok(teams
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|team| team.get("id").and_then(Value::as_str))
            .filter(|id| is_mattermost_id(id))
            .map(str::to_string)
            .collect())
    }

    /// A channel of one team by its handle, none when the bot can see none of that name.
    async fn mattermost_channel_by_handle(
        &self,
        server: &MattermostServer,
        team_id: &str,
        handle: &str,
    ) -> Result<Option<Channel>, ServerError> {
        match self
            .call_server(
                WorkspaceType::Mattermost,
                Method::GET,
                &server.url,
                &format!("/api/v4/teams/{team_id}/channels/name/{handle}"),
                &server.token,
                None,
            )
            .await
        {
            Ok(channel) => Ok(mattermost_channel(&channel)),
            Err(err) if matches!(err.status, Some(403 | 404)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// The channel of a team shown by that name: its public ones, and the private ones the bot
    /// is in (`listChannels`).
    async fn mattermost_channel_by_display_name(
        &self,
        server: &MattermostServer,
        team_id: &str,
        name: &str,
    ) -> Result<Option<Channel>, ServerError> {
        let is_named = |channel: &Value| {
            let text = |key: &str| channel.get(key).and_then(Value::as_str).unwrap_or_default();
            matches!(text("type"), "O" | "P")
                && (text("name") == name || text("display_name").to_lowercase() == name)
        };
        let mut paths: Vec<String> = (0..MATTERMOST_MAX_CHANNEL_PAGES)
            .map(|page| {
                format!("/api/v4/teams/{team_id}/channels?page={page}&per_page={MATTERMOST_CHANNELS_PER_PAGE}")
            })
            .collect();
        paths.push(format!("/api/v4/users/me/teams/{team_id}/channels"));
        let mut is_listed = false;
        for (at, path) in paths.iter().enumerate() {
            // The listing ends at its first short page; the bot's own channels come last.
            if is_listed && at + 1 < paths.len() {
                continue;
            }
            let page = self
                .call_server(
                    WorkspaceType::Mattermost,
                    Method::GET,
                    &server.url,
                    path,
                    &server.token,
                    None,
                )
                .await?;
            let channels = page.as_array().map(Vec::as_slice).unwrap_or_default();
            if let Some(found) = channels.iter().find(|channel| is_named(channel)) {
                return Ok(mattermost_channel(found));
            }
            is_listed = is_listed || channels.len() < MATTERMOST_CHANNELS_PER_PAGE;
        }
        Ok(None)
    }

    /// A Mattermost channel by its handle, as in `~incidents`, or its display name, as in
    /// "Incidents" (`findChannelByName`): in the team named and only there, else in the
    /// connection's default team first, then in the bot's other ones.
    async fn find_mattermost_channel(
        &self,
        server: &MattermostServer,
        channel_name: &str,
        team_id: Option<&str>,
    ) -> Result<Option<Channel>, ServerError> {
        let typed = channel_name.trim();
        let typed = typed.strip_prefix(['#', '~']).unwrap_or(typed);
        if typed.is_empty() {
            return Ok(None);
        }
        let handle = typed.to_lowercase();
        let named = team_id.map(str::trim).filter(|id| is_mattermost_id(id));
        let first = named
            .map(str::to_string)
            .or_else(|| server.team_id.clone().filter(|id| is_mattermost_id(id)));
        let mut teams: Vec<String> = first.iter().cloned().collect();
        if is_mattermost_channel_name(&handle) {
            for team in &teams {
                if let Some(channel) = self
                    .mattermost_channel_by_handle(server, team, &handle)
                    .await?
                {
                    return Ok(Some(channel));
                }
            }
        }
        if named.is_none() {
            for team in self.mattermost_teams_of_bot(server).await? {
                if teams.contains(&team) {
                    continue;
                }
                if is_mattermost_channel_name(&handle) {
                    if let Some(channel) = self
                        .mattermost_channel_by_handle(server, &team, &handle)
                        .await?
                    {
                        return Ok(Some(channel));
                    }
                }
                teams.push(team);
            }
        }
        // The first team refused the bot its channels: one it was taken out of. What Mattermost
        // answered is kept with OneUptime's words for it, so the rule's channel is marked for it.
        let mut first_refusal: Option<ServerError> = None;
        for team in &teams {
            match self
                .mattermost_channel_by_display_name(server, team, &handle)
                .await
            {
                Ok(Some(channel)) => return Ok(Some(channel)),
                Ok(None) => {}
                // A team the bot was taken out of refuses it its channels.
                Err(err) if err.status == Some(403) && Some(team) == first.as_ref() => {
                    let is_out = self
                        .mattermost_teams_of_bot(server)
                        .await
                        .is_ok_and(|teams| !teams.contains(team));
                    if !is_out {
                        return Err(err);
                    }
                    first_refusal = Some(err);
                }
                Err(err) => return Err(err),
            }
        }
        if let Some(refusal) = first_refusal {
            let message = if named.is_some() {
                format!("OneUptime's bot is not a member of the Mattermost team chosen for the channel {typed}, so it cannot look for the channel there. Add the bot to that team in Mattermost, or choose another team, then try again.")
            } else {
                format!("OneUptime's bot is no longer a member of the project's default Mattermost team, so it cannot look for the channel {typed} there, and its other teams do not have it. Add the bot back to that team in Mattermost, then try again.")
            };
            return Err(ServerError { message, ..refusal });
        }
        Ok(None)
    }

    // --------------------------------------------------------------- Matrix

    /// A room by its id, its alias or the name it is shown by among those the bot is in
    /// (`getWorkspaceChannelFromChannelName`); none when there is none.
    async fn find_matrix_room(
        &self,
        auth: &ProjectAuth,
        name: &str,
    ) -> Result<Option<Channel>, ServerError> {
        let (homeserver, token) = matrix_server(auth).map_err(ServerError::unanswered)?;
        let target = name.trim();
        if target.is_empty() {
            return Err(ServerError::unanswered(
                "Matrix room name or room ID is required.".to_string(),
            ));
        }
        let get = |path: String| {
            let (homeserver, token) = (homeserver.clone(), token.clone());
            async move {
                self.call_server(
                    WorkspaceType::Matrix,
                    Method::GET,
                    &homeserver,
                    &path,
                    &token,
                    None,
                )
                .await
            }
        };
        let name_of = |room_id: String| {
            let path = format!(
                "/_matrix/client/v3/rooms/{}/state/m.room.name",
                encode(&room_id)
            );
            let read = get(path);
            async move {
                read.await.ok().and_then(|state| {
                    state
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                })
            }
        };
        if target.starts_with('!') {
            let shown = name_of(target.to_string()).await;
            return Ok(Some(Channel::new(
                target,
                shown.as_deref().unwrap_or(target),
            )));
        }
        if target.starts_with('#') {
            match get(format!(
                "/_matrix/client/v3/directory/room/{}",
                encode(target)
            ))
            .await
            {
                Ok(answer) => {
                    if let Some(id) = answer
                        .get("room_id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                    {
                        return Ok(Some(Channel::new(id, target)));
                    }
                }
                Err(err) if err.status == Some(404) => {}
                Err(err) => return Err(err),
            }
        }
        let joined = get("/_matrix/client/v3/joined_rooms".to_string()).await?;
        let wanted = target.to_lowercase();
        for room_id in joined
            .get("joined_rooms")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let shown = name_of(room_id.to_string()).await;
            if room_id.to_lowercase() == wanted
                || shown
                    .as_deref()
                    .is_some_and(|shown| shown.to_lowercase() == wanted)
            {
                return Ok(Some(Channel::new(
                    room_id,
                    shown.as_deref().unwrap_or(room_id),
                )));
            }
        }
        Ok(None)
    }

    async fn post_in_matrix(
        &self,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
        posts: &mut WorkspaceChannelPosts<'_>,
    ) -> Result<BotPostResponse, NotPosted> {
        let mut response = BotPostResponse::default();
        let message = matrix_message(post.blocks, post.mentions, post.text);
        let mut posted_in: Vec<String> = Vec::new();
        let targets = post
            .channel_ids
            .iter()
            .map(|id| (Some(id.as_str()), id.as_str()))
            .chain(post.channel_names.iter().map(|name| (None, name.as_str())));
        for (by_id, name) in targets {
            if by_id.is_some_and(|id| post.except_channel_ids.iter().any(|ex| ex == id)) {
                continue;
            }
            let room = match self.find_matrix_room(auth, name).await {
                Ok(Some(room)) => room,
                Ok(None) => {
                    posts.record_channel_not_found(by_id);
                    response.error(
                        "",
                        name,
                        channel_not_found_reason(WorkspaceType::Matrix, name),
                    );
                    continue;
                }
                Err(err) => {
                    posts.record_channel_not_found(by_id);
                    let refusal = of_matrix(err.status, &err.code);
                    response.refused("", name, err.message, refusal);
                    continue;
                }
            };
            if !post.goes_to(&room) || posted_in.contains(&room.id) {
                continue;
            }
            posted_in.push(room.id.clone());
            let mut attempt = posts.start_post();
            let thread = post
                .thread_in(&room.id)
                .filter(|event| event.starts_with('$'));
            let mut is_thread_gone = false;
            let mut posted = match thread {
                Some(root) => {
                    let mut reply = message.clone();
                    reply["m.relates_to"] = json!({
                        "rel_type": "m.thread",
                        "event_id": root,
                        "is_falling_back": true,
                        "m.in_reply_to": { "event_id": root }
                    });
                    self.send_matrix_event(auth, &room.id, &reply).await
                }
                None => self.send_matrix_event(auth, &room.id, &message).await,
            };
            if thread.is_some() && posted.as_ref().is_err_and(ServerError::is_gone) {
                is_thread_gone = true;
                posted = self.send_matrix_event(auth, &room.id, &message).await;
            }
            match posted {
                Ok(event) => {
                    attempt.end(DeliveryOutcome::Sent);
                    let mut parts = PostedParts::default();
                    parts.add(event);
                    response.posted(&room, &parts, is_thread_gone);
                }
                Err(err) => {
                    attempt.end(DeliveryOutcome::Failed);
                    let refusal = of_matrix(err.status, &err.code);
                    response.refused(&room.id, &room.name, err.message, refusal);
                }
            }
        }
        Ok(response)
    }

    /// Sends a message event in a Matrix room: the event.
    async fn send_matrix_event(
        &self,
        auth: &ProjectAuth,
        room_id: &str,
        content: &Value,
    ) -> Result<String, ServerError> {
        let transaction = format!(
            "oneuptime-{}-{}",
            Utc::now().timestamp_millis(),
            Uuid::new_v4().simple()
        );
        let sent = self
            .call_matrix(
                auth,
                Method::PUT,
                &format!(
                    "/_matrix/client/v3/rooms/{}/send/m.room.message/{transaction}",
                    encode(room_id)
                ),
                Some(content),
            )
            .await?;
        Ok(sent
            .get("event_id")
            .and_then(Value::as_str)
            .filter(|event| !event.is_empty())
            .map_or(transaction, str::to_string))
    }

    /// One call to a project's Matrix homeserver.
    async fn call_matrix(
        &self,
        auth: &ProjectAuth,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError> {
        let (homeserver, token) = matrix_server(auth).map_err(ServerError::unanswered)?;
        self.call_server(
            WorkspaceType::Matrix,
            method,
            &homeserver,
            path,
            &token,
            body,
        )
        .await
    }
}

/// A Microsoft Teams channel, as Microsoft Graph gives it.
fn teams_channel(channel: &Value, team_id: &str) -> Channel {
    let text = |key: &str| channel.get(key).and_then(Value::as_str).unwrap_or_default();
    Channel {
        id: text("id").to_string(),
        name: text("displayName").to_string(),
        team_id: Some(team_id.to_string()),
        membership_type: channel
            .get("membershipType")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

/// A chat the connection keeps, by its id (`availableChats`).
pub(crate) fn chat_of<'a>(misc_data: &'a Value, chat_id: &str) -> Option<&'a Value> {
    misc_data
        .get("availableChats")
        .and_then(Value::as_object)?
        .get(chat_id)
        .filter(|chat| chat.is_object())
}

/// A Slack channel the connection keeps by its name (`readChannelFromCache`): for a
/// workspace of an Enterprise organization, only one kept as that workspace's, or kept before
/// workspaces were.
fn cached_slack_channel(misc_data: &Value, name: &str, team_id: Option<&str>) -> Option<Channel> {
    let entry = misc_data
        .get("channelCache")
        .and_then(Value::as_object)?
        .get(name)?;
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let cached_team = text("teamId");
    if let (Some(wanted), Some(cached)) = (team_id, cached_team) {
        if wanted != cached {
            return None;
        }
    }
    let mut channel = Channel::new(text("id")?, text("name").unwrap_or(name));
    channel.team_id = cached_team.map(str::to_string);
    Some(channel)
}

/// Why a rule's workspace of a Slack Enterprise organization cannot be posted in: OneUptime is
/// no longer added to it (`SlackOrganization.getNotAddedMessage`); none for a workspace it is
/// added to, for one before Slack listed any, or for a project connected to one workspace.
fn slack_workspace_not_added_for(
    organization: Option<&organization::OrganizationConnection>,
    team_id: Option<&str>,
) -> Option<String> {
    let team_id = team_id.filter(|id| !id.is_empty())?;
    let organization = organization?;
    if organization::is_workspace_added(organization, team_id) {
        return None;
    }
    organization_not_added_message_for(organization, team_id)
}

/// `SlackOrganization.getNotAddedMessage`.
fn organization_not_added_message_for(
    organization: &organization::OrganizationConnection,
    team_id: &str,
) -> Option<String> {
    let workspace = organization::workspace_name(organization, team_id);
    let name = if organization.enterprise_name.is_empty() {
        "your Slack Enterprise organization"
    } else {
        &organization.enterprise_name
    };
    Some(format!("OneUptime is no longer added to the {workspace} workspace of {name}. Add it again in Slack's organization settings, or pick another workspace on the rule."))
}

/// `MicrosoftTeamsUtil.getBotNotInTeamMessage`.
fn bot_not_in_team_message(channel_name: &str, membership_type: Option<&str>) -> String {
    if membership_type == Some("private") {
        return format!("The OneUptime app is not installed in the private channel \"{channel_name}\". In Microsoft Teams, open the channel, click the \"...\" menu, then Manage channel > Apps > Add an app, and add OneUptime. Installing OneUptime in the parent team does not cover private channels.");
    }
    format!("The OneUptime app is not installed in the Microsoft Teams team that owns \"{channel_name}\". In Microsoft Teams, click the \"...\" next to the team name, then Manage team > Apps > More apps, and add OneUptime. Installing OneUptime for yourself or in a chat is not the same as adding it to the team. If a tile named OneUptime is already listed there, it is a different package — the app from the Teams store points at OneUptime Cloud's bot and will never accept posts from this deployment. Remove it, then upload the manifest from Project Settings > Workspace > Microsoft Teams, which is the only package built with this deployment's MICROSOFT_TEAMS_APP_CLIENT_ID.")
}

/// `MicrosoftTeamsUtil.getRosterRejectionMessage`.
fn roster_rejection_message(
    channel_name: &str,
    membership_type: Option<&str>,
    state: InstallState,
    error: &TeamsError,
) -> String {
    let is_private = membership_type == Some("private");
    let first = if is_private {
        format!("\"{channel_name}\" is a private channel, which needs the app installed into the channel itself (channel \"...\" > Manage channel > Apps > Add an app) — a team-level install does not cover it")
    } else if state == InstallState::Installed {
        "the app installed in this team already matches this deployment's MICROSOFT_TEAMS_APP_CLIENT_ID, so the package is probably not the problem — the most likely remaining cause is the Azure Bot resource, below".to_string()
    } else {
        "the OneUptime app has not been added to this team (team \"...\" > Manage team > Apps > More apps), or the app that was added is a different package whose bot id is not this deployment's MICROSOFT_TEAMS_APP_CLIENT_ID".to_string()
    };
    let hint = match (state, is_private) {
        (InstallState::PermissionDenied, true) => format!(" OneUptime could not narrow this down because Microsoft Graph denied the installed-apps check: granting the {MICROSOFT_TEAMS_INSTALL_READ_PERMISSION} application permission to this deployment's app registration restores that check for team-level installs, though a private channel's own install still has to be confirmed in Microsoft Teams."),
        (InstallState::PermissionDenied, false) => format!(" OneUptime could not narrow this down because Microsoft Graph denied the installed-apps check: grant the {MICROSOFT_TEAMS_INSTALL_READ_PERMISSION} application permission to this deployment's app registration, re-grant admin consent, and try again to be told which cause it is."),
        _ => String::new(),
    };
    let said = match error {
        TeamsError::Api { message, .. } => serde_json::from_str::<Value>(message)
            .ok()
            .and_then(|body| {
                body.pointer("/error/message")
                    .or_else(|| body.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| message.clone()),
        other => other.to_string(),
    };
    let said = if said.trim().is_empty() {
        String::new()
    } else {
        format!(" Microsoft's response was: \"{said}\"")
    };
    format!("Microsoft Teams refused the message to \"{channel_name}\" because the OneUptime bot is not a member of that conversation. Likely causes: {first}; the Azure Bot resource for this deployment does not have the Microsoft Teams channel enabled.{hint}{said}")
}

/// A Mattermost channel, as the server gives it; none for one that cannot be read.
fn mattermost_channel(channel: &Value) -> Option<Channel> {
    let text = |key: &str| {
        channel
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let id = text("id").filter(|id| is_mattermost_id(id))?;
    let mut read = Channel::new(id, text("name").unwrap_or(id));
    read.team_id = text("team_id").map(str::to_string);
    read.membership_type = text("type").map(str::to_string);
    Some(read)
}

pub(crate) fn mattermost_server(auth: &ProjectAuth) -> Result<MattermostServer, String> {
    let (url, token, team_id) = auth
        .mattermost_credentials()
        .ok_or_else(|| cannot_post_as_bot_reason(WorkspaceType::Mattermost, true))?;
    Ok(MattermostServer {
        url,
        token,
        team_id,
    })
}

pub(crate) fn matrix_server(auth: &ProjectAuth) -> Result<(String, String), String> {
    auth.matrix_credentials()
        .ok_or_else(|| cannot_post_as_bot_reason(WorkspaceType::Matrix, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_draws_titles_and_markdown_and_no_divider() {
        let card = teams_card_of(&[
            PostBlock::Header("Incident Summary".to_string()),
            PostBlock::Markdown("**Total:** 2".to_string()),
            PostBlock::Divider,
            PostBlock::Markdown("_Sent_".to_string()),
        ]);
        assert_eq!(
            card["body"],
            json!([
                { "type": "TextBlock", "text": "Incident Summary", "size": "Large", "weight": "Bolder" },
                { "type": "TextBlock", "text": "**Total:** 2", "wrap": true, "markdown": true },
                { "type": "TextBlock", "text": "_Sent_", "wrap": true, "markdown": true }
            ])
        );
        assert_eq!(card["version"], json!("1.5"));
        assert_eq!(card["actions"], json!([]));
    }

    #[test]
    fn a_button_that_opens_a_page_is_a_cards_action_and_a_link_in_markdown() {
        let button = PostBlock::LinkButton {
            title: "Open Costs".to_string(),
            action_id: "open-cloud-costs".to_string(),
            url: "https://oneuptime.example.com/costs".to_string(),
        };
        let blocks = [PostBlock::Header("Costs".to_string()), button];
        let card = teams_card_of(&blocks);
        assert_eq!(card["body"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            card["actions"],
            json!([{
                "type": "Action.OpenUrl",
                "title": "Open Costs",
                "url": "https://oneuptime.example.com/costs",
                "style": "positive"
            }])
        );
        assert_eq!(
            markdown_of(&blocks),
            "#### Costs\n\n[Open Costs](https://oneuptime.example.com/costs)"
        );
    }

    #[test]
    fn a_post_is_one_markdown_text_for_mattermost() {
        assert_eq!(
            markdown_of(&[
                PostBlock::Header("Summary".to_string()),
                PostBlock::Markdown("**Total:** 2".to_string()),
                PostBlock::Divider,
            ]),
            "#### Summary\n\n**Total:** 2\n\n---"
        );
    }

    #[test]
    fn a_channel_the_connection_keeps_is_used_unless_it_is_another_workspaces() {
        let misc = json!({
            "channelCache": { "ops": { "id": "C1", "name": "ops", "teamId": "T1" } }
        });
        let kept =
            |team: Option<&str>| cached_slack_channel(&misc, "ops", team).map(|channel| channel.id);
        assert_eq!(kept(None).as_deref(), Some("C1"));
        assert_eq!(kept(Some("T1")).as_deref(), Some("C1"));
        assert_eq!(kept(Some("T2")), None);
        assert_eq!(cached_slack_channel(&misc, "dev", None), None);
    }
}
