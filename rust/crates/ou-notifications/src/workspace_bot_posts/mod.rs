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
mod mattermost_matrix;
mod teams;
#[cfg(test)]
mod tests;

pub use channels::{ChannelRefused, ChannelTopic, MessageNotUpdated, MessagePlace, NewChannel};
pub(crate) use mattermost_matrix::*;

pub(super) use chrono::Utc;
pub(super) use ou_db_pg::workspace_messaging::{WorkspaceMention, WorkspaceType};
pub(super) use ou_db_pg::PgService;
pub(super) use ou_delivery_ledger::{
    count_failed_before_send, count_not_sent, DeliveryChannel, DeliveryConfig, DeliveryDestination,
    DeliveryDispatch, DeliveryOutcome, DeliveryProvider,
};
pub(super) use ou_http_kit::{trusting_process_roots, PinnedDnsResolver, SsrfPolicy};
pub(super) use ou_markdown::{
    fit_text_to_length, is_teams_inline_image_supported, neutralize_chat_control_sequences,
    ChatInlineImages, ChatMarkdownPiece, FeedMarkdown, MarkdownArg, MicrosoftTeamsMessageSize,
    SLACK_MAX_BLOCKS_PER_MESSAGE, TEAMS_MAX_IMAGES_PER_CARD, TEAMS_MAX_IMAGE_BYTES_PER_CARD,
};
pub(super) use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
pub(super) use reqwest::{redirect, Client, Method};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::collections::HashMap;
pub(super) use std::fmt;
pub(super) use std::net::IpAddr;
pub(super) use std::sync::Arc;
pub(super) use std::time::Duration;
pub(super) use url::{Host, Url};
pub(super) use uuid::Uuid;

pub(super) use crate::blocked_projects::not_sent_reason;
pub(super) use crate::custom_channel::webhook_ssrf_policy_from_process_env;
pub(super) use crate::matrix_markdown::{matrix_content, MatrixPiece};
pub(super) use crate::mattermost_text::message_text;
pub(super) use crate::slack::{
    markdown_to_slack_mrkdwn, slack_blocks_of_long_message,
    trim_trailing_blank_lines_outside_fence, BuiltSlackBlocks, SlackBlockInput, SlackButton,
    SlackClient, SlackError, SlackReply,
};
pub(super) use crate::teams::{
    validate_graph_next_link, MicrosoftTeamsClient, MicrosoftTeamsCloud, TeamsError,
};
pub(super) use crate::workspace_broken_state::{
    destination_of, record_posts, BrokenNotice, PayloadRule, PostOutcome, Refused,
};
pub(super) use crate::workspace_connection::{read_project_auth, ProjectAuth};
pub(super) use crate::workspace_post_refusal::{
    of_matrix, of_mattermost, of_microsoft_teams, of_microsoft_teams_words, of_slack, PostRefusal,
    SLACK_WORKSPACE_NOT_ADDED_ERROR,
};
pub(super) use crate::workspace_refusal::{
    channel_not_found_reason, describe_matrix_refusal, describe_mattermost_refusal,
    describe_slack_error, describe_teams_error, microsoft_teams_family, workspace_display_name,
    MICROSOFT_TEAMS_REFUSALS,
};
pub(super) use crate::workspace_user_groups::organization;
pub(super) use crate::workspace_user_groups::teams::{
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
                        ChatMarkdownPiece::Markdown(text) => {
                            body.push(text_block(trim_trailing_blank_lines_outside_fence(&text)))
                        }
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
}
