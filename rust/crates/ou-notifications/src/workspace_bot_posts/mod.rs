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
pub mod mattermost_action_context;
mod mattermost_channels;
mod mattermost_matrix;
mod teams;
#[cfg(test)]
mod tests;

pub use channels::{ChannelRefused, ChannelTopic, MessageNotUpdated, MessagePlace, NewChannel};
pub use mattermost_action_context::{
    encode_mattermost_dialog_state, encode_mattermost_dialog_state_at, is_valid_mattermost_id,
    sign_mattermost_action_context, verify_mattermost_action_press, verify_mattermost_dialog_state,
    verify_mattermost_dialog_state_at, MattermostAction, MattermostPressedAction,
    MattermostSignedActions, VerifiedMattermostDialogState, MAX_MATTERMOST_ACTIONS_PER_CONTEXT,
};
use mattermost_channels::{find_channel, post_in_channel, teams_of_bot};
pub use mattermost_channels::{MattermostBot, MattermostChannel};
pub(crate) use mattermost_matrix::*;
pub use mattermost_matrix::{answer_or_refusal, json_answer, CheckedMattermostServer};

use async_trait::async_trait;
pub(super) use chrono::Utc;
use ou_base_api::signing_key::token_signing_key;
use ou_config::EnvSource;
pub(super) use ou_db_pg::workspace_messaging::{WorkspaceMention, WorkspaceType};
use ou_db_pg::DbError;
pub(super) use ou_db_pg::PgService;
pub(super) use ou_delivery_ledger::{
    count_failed_before_send, count_not_sent, DeliveryChannel, DeliveryConfig, DeliveryDestination,
    DeliveryDispatch, DeliveryOutcome, DeliveryProvider,
};
pub(super) use ou_http_kit::{pinned_client, trusting_process_roots, SsrfPolicy};
pub(super) use ou_markdown::{
    fit_text_to_length, is_teams_inline_image_supported, with_addresses_in_place, ChatInlineImages,
    ChatMarkdownPiece, FeedMarkdown, MarkdownArg, MicrosoftTeamsMessageSize,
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
pub(super) use url::Host;
pub(super) use uuid::Uuid;

pub(super) use crate::blocked_projects::not_sent_reason;
pub(super) use crate::custom_channel::webhook_ssrf_policy_from_process_env;
pub(super) use crate::matrix_markdown::{matrix_content, MatrixPiece};
pub(super) use crate::mattermost_text::message_text;
pub(super) use crate::slack::{
    slack_blocks_of_long_message, trim_trailing_blank_lines_outside_fence, BuiltSlackBlocks,
    NamedSlackChannel, SlackBlockInput, SlackButton, SlackChannelNames, SlackClient, SlackError,
    SlackReply,
};
pub(super) use crate::teams::{validate_graph_next_link, MicrosoftTeamsClient, TeamsError};
use crate::tries::Failure;
pub(super) use crate::workspace_broken_state::{
    destination_of, record_posts, PayloadRule, PostOutcome, Refused,
};
use crate::workspace_connection::read_project_auths;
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

/// The most pages of a Slack channel's members read for one person (`maxPages`).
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

/// What the list after a message's buttons says in Mattermost.
const MATTERMOST_MENU_NAME: &str = "More actions…";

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
    /// What fewer people need, in a menu after the buttons (`menuButtons`): Slack's ⋯, the card
    /// menu of Microsoft Teams, a list in Mattermost. Choosing an entry is a press of its button.
    Menu(Vec<PostButton>),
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
    /// The people its Markdown mentions, as the workspace spells each. In Microsoft Teams,
    /// Mattermost and Matrix nobody else is told; Slack tells whoever a mention in it names.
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
    /// When Slack asked to wait longer than the inline retry cap (`429 Retry-After`), the
    /// delay to re-queue remaining destinations in `WorkspacePostsOwed` (#21685).
    pub(crate) retry_after: Option<Duration>,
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

    fn note_rate_limit(&mut self, wait: Duration) {
        self.retry_after = Some(match self.retry_after {
            Some(existing) => existing.max(wait),
            None => wait,
        });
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

impl From<NamedSlackChannel> for Channel {
    fn from(found: NamedSlackChannel) -> Self {
        Self {
            team_id: found.team_id,
            ..Self::new(&found.id, &found.name)
        }
    }
}

/// Whether Slack has no such channel, or none the bot can see.
fn is_slack_channel_gone(error: &SlackError) -> bool {
    matches!(error, SlackError::Api { code, .. } if code == "channel_not_found")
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
                for piece in ChatInlineImages::split(&with_addresses_in_place(text)).pieces {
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
            PostBlock::Markdown(text) => {
                let text = ChatInlineImages::to_text(&with_addresses_in_place(text));
                body.push(text_block(&text));
            }
            PostBlock::Context(text) => {
                let mut small = text_block(text);
                small["isSubtle"] = json!(true);
                small["size"] = json!("Small");
                small["spacing"] = json!("Medium");
                body.push(small);
            }
            PostBlock::Buttons(buttons) => actions.extend(buttons.iter().map(teams_action)),
            PostBlock::Menu(entries) => actions.extend(entries.iter().map(|entry| {
                let mut action = teams_action(entry);
                action["mode"] = json!("secondary");
                action
            })),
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
            PostBlock::Buttons(_) | PostBlock::Menu(_) => String::new(),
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

/// Where this server's API is reached (`AppApiClientUrl`), as `env` names it: what a workspace
/// calls when somebody presses a button of a message.
pub(crate) fn app_api_url(env: &EnvSource) -> String {
    let host = env.get("HOST").unwrap_or_default();
    let host = match host.trim().trim_end_matches('/') {
        "" => "localhost",
        host => host,
    };
    format!("{}://{host}/api", env.http_protocol())
}

/// Signing options for interactive Mattermost button attachments (`MattermostUtil.toPost`).
pub(super) struct MattermostSigning<'a> {
    pub(super) team_id: &'a str,
    pub(super) channel_id: Option<&'a str>,
    pub(super) interactive_url: &'a str,
    pub(super) token_signing_key: &'a str,
}

impl MattermostSigning<'_> {
    /// One thing to press in an attachment: a button for one action, a list for several. Its
    /// context says what it does, signed, since Mattermost sends it back as it was. None for what
    /// cannot be signed.
    fn action(&self, id: usize, name: &str, buttons: &[&PostButton]) -> Option<Value> {
        let context = sign_mattermost_action_context(
            self.token_signing_key,
            &MattermostSignedActions {
                team_id: self.team_id.to_owned(),
                channel_id: self
                    .channel_id
                    .filter(|id| is_valid_mattermost_id(id))
                    .map(str::to_owned),
                actions: buttons
                    .iter()
                    .map(|button| MattermostAction {
                        action_id: button.action_id.clone(),
                        value: button.value.clone(),
                    })
                    .collect(),
            },
        )
        .ok()?;
        Some(json!({
            "id": format!("action{id}"),
            "name": name,
            "type": "button",
            "integration": {
                "url": self.interactive_url,
                "context": context,
            }
        }))
    }

    /// The list after the buttons. Which entry was chosen comes back as its place in the list.
    fn menu(&self, id: usize, entries: &[&PostButton]) -> Option<Value> {
        let entries = &entries[..entries.len().min(MAX_MATTERMOST_ACTIONS_PER_CONTEXT)];
        let mut menu = self.action(id, MATTERMOST_MENU_NAME, entries)?;
        menu["type"] = json!("select");
        menu["options"] = entries
            .iter()
            .enumerate()
            .map(|(at, entry)| json!({ "text": entry.title, "value": at.to_string() }))
            .collect();
        Some(menu)
    }
}

/// The buttons a press of which asks this server for something: of the rows, then of the menus.
fn pressed_here(blocks: &[PostBlock]) -> [Vec<&PostButton>; 2] {
    let mut rows = Vec::new();
    let mut menus = Vec::new();
    for block in blocks {
        let (buttons, into) = match block {
            PostBlock::Buttons(buttons) => (buttons, &mut rows),
            PostBlock::Menu(entries) => (entries, &mut menus),
            _ => continue,
        };
        let is_pressed_here =
            |button: &&PostButton| button.url.is_none() && !button.action_id.is_empty();
        into.extend(buttons.iter().filter(is_pressed_here));
    }
    [rows, menus]
}

/// A message as a Mattermost post says it (`MattermostUtil.toPost`): its text, its links, and
/// any signed interactive action buttons in an attachment under it.
fn mattermost_post(
    blocks: &[PostBlock],
    mentions: &[WorkspaceMention],
    text: Option<&str>,
    signing: Option<&MattermostSigning<'_>>,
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
    let mut actions: Vec<Value> = Vec::new();
    if let Some(sign) = signing.filter(|s| {
        !s.token_signing_key.is_empty()
            && !s.interactive_url.is_empty()
            && is_valid_mattermost_id(s.team_id)
    }) {
        let [buttons, menu] = pressed_here(blocks);
        for (id, button) in buttons.iter().enumerate() {
            let Some(mut item) = sign.action(id, &button.title, &[*button]) else {
                continue;
            };
            if button.is_primary {
                item["style"] = json!("primary");
            }
            actions.push(item);
        }
        if !menu.is_empty() {
            actions.extend(sign.menu(buttons.len(), &menu));
        }
    }
    if !links.is_empty() || !actions.is_empty() {
        let mut attachment = Map::new();
        attachment.insert(
            "fallback".to_owned(),
            json!(fit_text_to_length(
                text.unwrap_or("OneUptime").trim(),
                MATTERMOST_NOTIFICATION_TEXT_MAX_LENGTH,
                "…",
            )),
        );
        if !links.is_empty() {
            attachment.insert(
                "text".to_owned(),
                json!(message_text(&links.join(" · "), &[])),
            );
        }
        if !actions.is_empty() {
            attachment.insert("actions".to_owned(), Value::Array(actions));
        }
        post["props"] = json!({
            "attachments": [Value::Object(attachment)]
        });
    }
    post
}

/// A direct message to somebody in Mattermost (`MattermostUtil.sendDirectMessageToUser`). A press
/// in a direct message names no team, so its buttons are signed once the channel it goes to is
/// known, and hold in that channel alone.
#[derive(Clone, PartialEq, Eq)]
pub struct MattermostDirectMessage {
    blocks: Vec<PostBlock>,
    /// The line its notification shows.
    notification_text: String,
    /// Where a press of a button is sent.
    interactive_url: String,
    token_signing_key: String,
}

impl fmt::Debug for MattermostDirectMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MattermostDirectMessage")
            .field("blocks", &self.blocks)
            .finish_non_exhaustive()
    }
}

impl MattermostDirectMessage {
    /// What is posted in the direct message channel `channel_id`, through a connection whose
    /// team is `team_id`.
    pub fn post_in(&self, channel_id: &str, team_id: &str) -> Value {
        let signing = MattermostSigning {
            team_id,
            channel_id: Some(channel_id),
            interactive_url: &self.interactive_url,
            token_signing_key: &self.token_signing_key,
        };
        let text = Some(self.notification_text.as_str());
        let mut post = mattermost_post(&self.blocks, &[], text, Some(&signing));
        post["channel_id"] = json!(channel_id);
        post
    }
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
            // Matrix has no buttons: only what opens a page is said there.
            PostBlock::Buttons(_) | PostBlock::Menu(_) => {
                MatrixPiece::Links(links_of(std::slice::from_ref(block)))
            }
            PostBlock::LinkButton { title, url, .. } => {
                MatrixPiece::Links(vec![(title.as_str(), url.as_str())])
            }
            PostBlock::Divider => MatrixPiece::Divider,
        })
        .collect();
    matrix_content(&pieces, mentions, text)
}

/// A message's blocks rendered as Slack Block Kit JSON (`buildSlackBlocks`).
pub fn slack_blocks_of(blocks: &[PostBlock]) -> Vec<Value> {
    crate::slack::build_slack_blocks(&slack_inputs(blocks), &HashMap::new(), false).blocks
}

fn slack_button(button: &PostButton) -> SlackButton {
    SlackButton {
        title: button.title.clone(),
        action_id: button.action_id.clone(),
        value: Some(button.value.clone()),
        url: button.url.clone(),
        style: button.is_primary.then(|| "primary".to_string()),
    }
}

/// A message's blocks, as the Slack builder takes them. A mention in their Markdown tells whom it
/// names, since the team wrote it: in an incident's description or its template, or in a note.
/// What a visitor, a monitored system or OneUptime AI wrote is stored with its mentions broken,
/// and a title or a name is escaped where a message places it.
fn slack_inputs(blocks: &[PostBlock]) -> Vec<SlackBlockInput> {
    blocks
        .iter()
        .map(|block| match block {
            PostBlock::Header(text) => SlackBlockInput::Header(text.clone()),
            PostBlock::Markdown(text) => SlackBlockInput::Markdown(text.clone()),
            PostBlock::Context(text) => SlackBlockInput::Context(vec![text.clone()]),
            PostBlock::Buttons(buttons) => {
                SlackBlockInput::Buttons(buttons.iter().map(slack_button).collect())
            }
            PostBlock::Menu(entries) => {
                SlackBlockInput::Menu(entries.iter().map(slack_button).collect())
            }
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
pub struct ServerError {
    /// Its HTTP status; none when it did not answer, or was not called.
    pub status: Option<u16>,
    /// Mattermost's error id, Matrix's `errcode`.
    pub code: String,
    pub message: String,
}

impl ServerError {
    /// A call that had no answer, or was not made: why, in words a person can act on.
    pub fn unanswered(message: String) -> Self {
        Self {
            status: None,
            code: String::new(),
            message,
        }
    }

    /// Whether the same call may be answered another time.
    fn passes(&self) -> bool {
        self.status
            .is_none_or(|status| Failure::of_status(status).is_some())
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
    interactive_api_base: String,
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
        let teams_cloud = std::env::var("MICROSOFT_TEAMS_CLOUD").ok();
        let env = EnvSource::from_process_env().unwrap_or_default();
        Self {
            pool,
            service,
            slack: SlackClient::default(),
            teams: MicrosoftTeamsClient::of_setting(teams_cloud.as_deref()),
            teams_app: TeamsAppCredentials::of_process(),
            http: trusting_process_roots(Client::builder())
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
            ssrf_policy: webhook_ssrf_policy_from_process_env(),
            interactive_api_base: app_api_url(&env),
        }
    }

    /// The key Mattermost's buttons are signed with, which a press of one is checked with. None
    /// while it cannot be read: a message goes out without its buttons then.
    pub(super) async fn mattermost_signing_key(&self) -> Option<String> {
        let key = token_signing_key(&self.pool, Some(self.service.encryption_secret())).await;
        key.inspect_err(
            |error| tracing::error!(%error, "Messages go to Mattermost without their buttons: the key that signs them could not be read."),
        )
        .ok()
    }

    /// `blocks` as a direct message in Mattermost, whose buttons `token_signing_key` signs.
    pub fn mattermost_direct_message(
        &self,
        blocks: Vec<PostBlock>,
        notification_text: &str,
        token_signing_key: &str,
    ) -> MattermostDirectMessage {
        MattermostDirectMessage {
            blocks,
            notification_text: notification_text.to_owned(),
            interactive_url: self.mattermost_interactive_url(),
            token_signing_key: token_signing_key.to_owned(),
        }
    }

    /// Where Mattermost sends a press of a button.
    fn mattermost_interactive_url(&self) -> String {
        format!("{}/mattermost/interactive", self.interactive_api_base)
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
        self.teams_app.client().is_some()
    }

    /// Whether a master admin blocked the project (`BlockedProjectNotifications.isBlocked`);
    /// not blocked when that cannot be told.
    pub async fn is_project_blocked(&self, project_id: Uuid) -> bool {
        self.read_is_blocked(project_id).await.unwrap_or(false)
    }

    /// Whether a master admin blocked the project, or why that cannot be told.
    pub(crate) async fn read_is_blocked(&self, project_id: Uuid) -> Result<bool, sqlx::Error> {
        let is_blocked = sqlx::query_scalar::<_, Option<bool>>(
            r#"SELECT "isBlocked" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(is_blocked.flatten().unwrap_or(false))
    }

    /// The project's connections, their tokens decrypted: the newest one to each workspace.
    pub(crate) async fn project_auths(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<(WorkspaceType, ProjectAuth)>, DbError> {
        read_project_auths(&self.service, &project_id.to_string()).await
    }

    /// The project's connection to a workspace, its token decrypted; or, for the line of what was
    /// to be posted, that it could not be read. Why not is for the server's log.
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
        .map_err(|error| {
            let name = workspace_display_name(workspace_type);
            tracing::error!(%project_id, %error, "Could not read a project's connection to {name}.");
            format!("OneUptime could not read this project's connection to {name}.")
        })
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
    /// connection marks it - and its project's owners and admins are owed it once - a refusal of a
    /// channel marks the rules posting there, and a post that went out clears both. Never fails.
    pub(crate) async fn record_posts(&self, project_id: Uuid, posts: &[PostOutcome]) {
        record_posts(&self.pool, project_id, posts).await;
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
                .find_slack_channel(project_id, &auth, channel_name, team_id)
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
            WorkspaceType::Mattermost => {
                let server = &mattermost_server(&auth)?;
                let bot = BotOfConnection {
                    posts: self,
                    server,
                };
                find_channel(&bot, channel_name, team_id, server.team_id.as_deref())
                    .await
                    .map(|channel| channel.is_some())
                    .map_err(|err| err.message)
            }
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
        // Never sleep through a long Slack `Retry-After` inside a worker slot (#21685):
        // post to all known channels first and let `RecordChannels` defer rate-limited ones.
        crate::tries::without_long_waits(Duration::from_secs(5), async {
            self.post_in_slack_inner(project_id, auth, post, posts)
                .await
        })
        .await
    }

    async fn post_in_slack_inner(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
        posts: &mut WorkspaceChannelPosts<'_>,
    ) -> Result<BotPostResponse, NotPosted> {
        let token = auth.auth_token.as_str();
        let organization = self.slack_organization(project_id, auth).await;
        let names = self.slack_channel_names(project_id, auth);
        let mut response = BotPostResponse::default();
        // Each with the name the connection kept it under, when it was not looked for now.
        let mut channels: Vec<(Channel, Option<&str>)> = Vec::new();
        let mut uncached_names: Vec<&str> = Vec::new();
        // Resolve cached and recently-missing names first so known channels always post even
        // when an uncached lookup hits Slack's rate limit (#21685).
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
            if let Some(found) = names.kept(name, post.team_id) {
                channels.push((found.into(), Some(name)));
            } else if names.is_known_missing(name, post.team_id) {
                posts.record_channel_not_found(None);
                response.refused(
                    "",
                    name,
                    channel_not_found_reason(WorkspaceType::Slack, name),
                    Some(PostRefusal::of_channel("channel_not_found")),
                );
            } else {
                uncached_names.push(name);
            }
        }
        for name in uncached_names {
            if response.retry_after.is_some() {
                break;
            }
            match names.find(name, post.team_id, organization.as_ref()).await {
                Ok(Some(found)) => {
                    let kept_as = found.was_kept.then_some(name);
                    channels.push((found.into(), kept_as));
                }
                // The rule's channel takes none of its posts (#12939).
                Ok(None) => {
                    posts.record_channel_not_found(None);
                    response.refused(
                        "",
                        name,
                        channel_not_found_reason(WorkspaceType::Slack, name),
                        Some(PostRefusal::of_channel("channel_not_found")),
                    );
                }
                Err(err) => {
                    if let Some(wait) = err.rate_limit_retry_after() {
                        response.note_rate_limit(wait);
                        continue;
                    }
                    return Err(slack_did_not_answer(err));
                }
            }
        }
        for channel_id in post.channel_ids {
            if post.except_channel_ids.contains(channel_id) {
                continue;
            }
            // A channel Slack will not name is posted in all the same, under its id.
            let channel = match self.slack.conversations_info(token, channel_id).await {
                Ok(info) => Channel::new(&info.id, &info.name),
                Err(err) => {
                    tracing::debug!(error = %err, %channel_id, "Slack did not name a channel.");
                    Channel::new(channel_id, channel_id)
                }
            };
            channels.push((channel, None));
        }
        channels.retain(|(channel, _)| post.goes_to(channel));
        let inputs = slack_inputs(post.blocks);
        let without_images = slack_blocks_of_long_message(&inputs, &HashMap::new());
        let images = if channels.is_empty() {
            HashMap::new()
        } else {
            let texts: Vec<&str> = post
                .blocks
                .iter()
                .filter_map(|block| match block {
                    PostBlock::Markdown(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            self.slack.upload_images_in(token, &texts).await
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
        for (mut channel, kept_as) in channels {
            let mut attempt = posts.start_post();
            let mut posted = self
                .post_slack_blocks(token, bot_user_id, &channel, &blocks, &without_images, post)
                .await;
            let is_gone = posted.as_ref().is_err_and(is_slack_channel_gone);
            if let Some(name) = kept_as.filter(|_| is_gone) {
                // Deleted since the connection kept it, and maybe made again.
                match names
                    .find_instead_of(&channel.id, name, post.team_id, organization.as_ref())
                    .await
                {
                    Ok(Some(found)) => {
                        channel = found.into();
                        if !post.goes_to(&channel) {
                            attempt.end(DeliveryOutcome::NotSent);
                            continue;
                        }
                        posted = self
                            .post_slack_blocks(
                                token,
                                bot_user_id,
                                &channel,
                                &blocks,
                                &without_images,
                                post,
                            )
                            .await;
                    }
                    Ok(None) => {}
                    Err(err) => posted = Err(err),
                }
            }
            match posted {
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
                    if let Some(wait) = err.rate_limit_retry_after() {
                        response.note_rate_limit(wait);
                        continue;
                    }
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
        self.find_slack_channel(project_id, auth, channel_name, team_id)
            .await
            .map_err(|err| err.reason)
    }

    /// A Slack channel by its name, as [`SlackChannelNames::find`] finds it - in the workspace
    /// named, or in each, for a project connected to a whole Enterprise organization.
    async fn find_slack_channel(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        channel_name: &str,
        team_id: Option<&str>,
    ) -> Result<Option<Channel>, NotPosted> {
        let organization = self.slack_organization(project_id, auth).await;
        if let Some(reason) = slack_workspace_not_added_for(organization.as_ref(), team_id) {
            return Err(NotPosted::refused(
                reason,
                Some(PostRefusal::of_channel(SLACK_WORKSPACE_NOT_ADDED_ERROR)),
            ));
        }
        self.slack_channel_names(project_id, auth)
            .find(channel_name, team_id, organization.as_ref())
            .await
            .map(|found| found.map(Channel::from))
            .map_err(slack_did_not_answer)
    }

    /// The channels of the project's Slack connection, by their names.
    fn slack_channel_names<'a>(
        &'a self,
        project_id: Uuid,
        auth: &'a ProjectAuth,
    ) -> SlackChannelNames<'a> {
        SlackChannelNames {
            slack: &self.slack,
            kept_in: Some((&self.pool, project_id)),
            workspace_project_id: &auth.workspace_project_id,
            auth_token: &auth.auth_token,
            misc_data: &auth.misc_data,
        }
    }

    /// The Slack Enterprise organization the project is connected to, when it is a whole one: its
    /// workspaces are read from Slack again when that was long ago.
    async fn slack_organization(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
    ) -> Option<organization::OrganizationConnection> {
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
}

/// Why a message is not posted when Slack does not say which channels it has.
fn slack_did_not_answer(error: SlackError) -> NotPosted {
    NotPosted::refused(describe_slack_error(&error), of_slack(&error))
}

#[cfg(test)]
mod workspace_bot_posts_unit_tests {
    use super::*;
    use crate::teams::MicrosoftTeamsCloud;
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::{Json, Router};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_http_kit::{AllowlistEntry, SsrfPolicy};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn bot_posts_renderers_errors_and_live_mock_channel_and_post_edges(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure error / message / renderer helpers
        assert!(cannot_post_as_bot_reason(WorkspaceType::Slack, true).contains("reconnect"));
        assert!(cannot_post_as_bot_reason(WorkspaceType::Matrix, false).contains("not connected"));
        assert!(
            mattermost_matrix::bot_not_in_team_message("ops", Some("private"))
                .contains("private channel")
        );
        assert!(mattermost_matrix::bot_not_in_team_message("ops", None).contains("Manage team"));
        assert!(mattermost_matrix::roster_rejection_message(
            "ops",
            Some("private"),
            InstallState::PermissionDenied,
            &TeamsError::Transport("403".to_owned()),
        )
        .contains("private channel"));
        assert!(mattermost_matrix::roster_rejection_message(
            "ops",
            None,
            InstallState::PermissionDenied,
            &TeamsError::Transport("403".to_owned()),
        )
        .contains("admin consent"));

        let srv_err = ServerError::unanswered("timed out".to_owned());
        let msg_nu = MessageNotUpdated::from(srv_err);
        assert_eq!(msg_nu.reason, "timed out");
        assert!(!msg_nu.is_gone);
        let np = NotPosted::from("denied".to_owned());
        assert_eq!(np.reason, "denied");

        // Header + Context + LinkButton in Slack & Matrix block renderers + except_channel_ids
        let blocks = vec![
            PostBlock::Header("Head".to_owned()),
            PostBlock::Markdown("Body".to_owned()),
            PostBlock::Context("Ctx".to_owned()),
            PostBlock::LinkButton {
                title: "Open".to_owned(),
                action_id: "act".to_owned(),
                url: "https://app.test/1".to_owned(),
            },
        ];
        let slack_blocks = slack_blocks_of(&blocks);
        assert_eq!(slack_blocks.len(), 4);
        let matrix_body = matrix_message(&blocks, &[], None);
        assert!(matrix_body.is_object());

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mode = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/slack/{method}",
                any({
                    let mode = Arc::clone(&mode);
                    move |Path(method): Path<String>| {
                        let mode = Arc::clone(&mode);
                        async move {
                            let m = mode.load(Ordering::SeqCst);
                            match method.as_str() {
                                "conversations.create" => match m {
                                    1 => (
                                        StatusCode::OK,
                                        Json(json!({ "ok": false, "error": "team_access_not_granted" })),
                                    ),
                                    _ => (StatusCode::OK, Json(json!({ "ok": true, "channel": {} }))),
                                },
                                "conversations.invite" => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "cant_invite_self" })),
                                ),
                                "conversations.info" => match m {
                                    1 => (
                                        StatusCode::OK,
                                        Json(json!({ "ok": false, "error": "channel_not_found" })),
                                    ),
                                    _ => (
                                        StatusCode::OK,
                                        Json(json!({ "ok": false, "error": "fatal_error" })),
                                    ),
                                },
                                "users.info" | "users.lookupByEmail" | "conversations.setTopic"
                                | "conversations.archive" => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "invalid_auth" })),
                                ),
                                _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                            }
                        }
                    }
                }),
            )
            .route(
                "/{tenant}/oauth2/v2.0/token",
                any(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({ "access_token": "graph.tok.jwt", "expires_in": 3600 })),
                    )
                }),
            )
            .route(
                "/v1.0/teams/{team}/channels",
                any(|| async { (StatusCode::CREATED, Json(json!({ "displayName": "no-id" }))) }),
            )
            .route(
                "/v1.0/teams/{team}/installedApps",
                any({
                    let mode = Arc::clone(&mode);
                    move || {
                        let mode = Arc::clone(&mode);
                        async move {
                            match mode.load(Ordering::SeqCst) {
                                0 => (StatusCode::OK, Json(json!({ "value": [] }))),
                                1 => (
                                    StatusCode::FORBIDDEN,
                                    Json(json!({ "error": { "code": "Authorization_RequestDenied", "message": "denied" } })),
                                ),
                                2 => (
                                    StatusCode::OK,
                                    Json(json!({ "value": [], "@odata.nextLink": "https://evil.example/next" })),
                                ),
                                _ => (
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    Json(json!({ "error": { "message": "boom" } })),
                                ),
                            }
                        }
                    }
                }),
            )
            .route(
                "/api/v4/channels",
                any(|| async { (StatusCode::CREATED, Json(json!({ "name": "no-id" }))) }),
            )
            .route(
                "/api/v4/channels/{cid}",
                any(|| async { (StatusCode::OK, Json(json!({ "name": "no-id" }))) }),
            )
            .route(
                "/api/v4/teams/{tid}/channels/name/{name}",
                any(|| async { (StatusCode::FORBIDDEN, Json(json!({ "message": "forbidden" }))) }),
            )
            .route(
                "/api/v4/users/me/teams",
                any(|| async { (StatusCode::OK, Json(json!([{ "id": "other-team" }]))) }),
            )
            .route(
                "/api/v4/posts",
                any({
                    let mode = Arc::clone(&mode);
                    move || {
                        let mode = Arc::clone(&mode);
                        async move {
                            if mode.load(Ordering::SeqCst) == 1 {
                                (StatusCode::FORBIDDEN, Json(json!({ "message": "not in channel" })))
                            } else {
                                (StatusCode::CREATED, Json(json!({ "message": "no-id" })))
                            }
                        }
                    }
                }),
            )
            .route(
                "/_matrix/client/v3/createRoom",
                any(|| async { (StatusCode::OK, Json(json!({}))) }),
            )
            .route(
                "/_matrix/client/v3/rooms/{room}/invite",
                any({
                    let mode = Arc::clone(&mode);
                    move || {
                        let mode = Arc::clone(&mode);
                        async move {
                            if mode.load(Ordering::SeqCst) == 1 {
                                (
                                    StatusCode::FORBIDDEN,
                                    Json(json!({ "errcode": "M_FORBIDDEN", "error": "User is already in the room" })),
                                )
                            } else {
                                (
                                    StatusCode::FORBIDDEN,
                                    Json(json!({ "errcode": "M_FORBIDDEN", "error": "no permission" })),
                                )
                            }
                        }
                    }
                }),
            )
            .fallback(any(|| async {
                (StatusCode::NOT_FOUND, Json(json!({ "errcode": "M_NOT_FOUND", "error": "not found" })))
            }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let secret = "0123456789abcdef0123456789abcdef";
        let svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: secret.to_owned(),
                ..PgServiceConfig::default()
            },
        ));
        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.graph_origin_override = Some(base.clone());
        teams.sign_in_origin_override = Some(base.clone());
        let ssrf = SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .chain(AllowlistEntry::parse("localhost"))
                .collect(),
            ..SsrfPolicy::default()
        };
        let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc))
            .with_slack_client(SlackClient::new(format!("{base}/slack"), false))
            .with_teams_client(teams)
            .with_teams_app(TeamsAppCredentials {
                client_id: Some("cid".to_owned()),
                client_secret: Some("csec".to_owned()),
                tenant_id: Some("t1".to_owned()),
            })
            .with_ssrf_policy(ssrf);

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'BP WaveE2', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("bp-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // 1. Unconnected project -> post returns not_sent, does_channel_exist returns Err
        let mut slack_post = BotPost::new(WorkspaceType::Slack, &blocks);
        let ch_names = vec!["general".to_owned()];
        slack_post.channel_names = &ch_names;
        let not_sent = posts.post(project_id, &slack_post).await;
        assert!(not_sent
            .not_sent_reason
            .as_deref()
            .is_some_and(|r| r.to_lowercase().contains("not connected")));
        assert!(posts
            .does_channel_exist(project_id, WorkspaceType::Slack, "general", None)
            .await
            .is_err());

        // 2. Slack create_channel: org with empty workspaces (blank & named enterprise), team_access_not_granted, missing id
        let org_empty_auth = ProjectAuth {
            id: Some(Uuid::new_v4()),
            auth_token: "xoxb-1".to_owned(),
            auth_token_expires_at: None,
            workspace_project_id: "E1".to_owned(),
            misc_data: json!({
                "isEnterpriseInstall": true,
                "enterpriseId": "E1",
                "enterpriseName": "",
                "workspacesReadAt": chrono::Utc::now().to_rfc3339(),
                "workspaces": []
            }),
            is_broken: false,
        };
        assert!(posts
            .create_channel(
                project_id,
                WorkspaceType::Slack,
                &org_empty_auth,
                "inc-1",
                true,
                None
            )
            .await
            .is_err_and(|e| e.is_workspace_not_added));

        let org_with_ws = ProjectAuth {
            misc_data: json!({
                "isEnterpriseInstall": true,
                "enterpriseId": "E1",
                "enterpriseName": "AcmeOrg",
                "defaultWorkspaceId": "T1",
                "workspacesReadAt": chrono::Utc::now().to_rfc3339(),
                "workspaces": [{ "id": "T1", "name": "Eng" }]
            }),
            ..org_empty_auth.clone()
        };
        mode.store(1, Ordering::SeqCst);
        assert!(posts
            .create_channel(
                project_id,
                WorkspaceType::Slack,
                &org_with_ws,
                "inc-1",
                true,
                Some("T1")
            )
            .await
            .is_err());
        mode.store(0, Ordering::SeqCst);
        assert!(posts
            .create_channel(
                project_id,
                WorkspaceType::Slack,
                &org_with_ws,
                "inc-1",
                false,
                Some("T1")
            )
            .await
            .is_err_and(|e| e.reason.contains("did not say which channel")));

        // Slack invite / info / user / topic / archive errors
        assert!(posts
            .invite(WorkspaceType::Slack, &org_with_ws, "C1", "U1")
            .await
            .is_err());
        assert!(posts
            .account_by_email(WorkspaceType::Slack, &org_with_ws, "a@b.test")
            .await
            .is_err());
        assert!(posts
            .name_of_account(project_id, WorkspaceType::Slack, &org_with_ws, "U1")
            .await
            .is_err());
        mode.store(1, Ordering::SeqCst);
        assert!(posts
            .topic(WorkspaceType::Slack, &org_with_ws, "C1")
            .await?
            .is_none());
        mode.store(0, Ordering::SeqCst);
        assert!(posts
            .topic(WorkspaceType::Slack, &org_with_ws, "C1")
            .await
            .is_err());
        assert!(posts
            .set_topic(WorkspaceType::Slack, &org_with_ws, "C1", "t")
            .await
            .is_err());
        assert!(posts
            .archive_channel(WorkspaceType::Slack, &org_with_ws, "C1")
            .await
            .is_err());

        // 3. Teams create_channel missing id & is_app_installed_in_team (NotInstalled, PermissionDenied, Unknown nextLink, Unknown 500)
        let teams_auth = ProjectAuth {
            id: Some(Uuid::new_v4()),
            auth_token: "graph.tok.jwt".to_owned(),
            auth_token_expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
            workspace_project_id: "t1".to_owned(),
            misc_data: json!({ "tenantId": "t1", "botId": "bot-1" }),
            is_broken: false,
        };
        assert!(posts
            .create_channel(
                project_id,
                WorkspaceType::MicrosoftTeams,
                &teams_auth,
                "inc-1",
                false,
                Some("team-1")
            )
            .await
            .is_err_and(|e| e.reason.contains("did not say which channel")));
        for (m, expected) in [
            (0, InstallState::NotInstalled),
            (1, InstallState::PermissionDenied),
            (2, InstallState::Unknown),
            (3, InstallState::Unknown),
        ] {
            mode.store(m, Ordering::SeqCst);
            assert_eq!(
                posts
                    .is_app_installed_in_team(project_id, &teams_auth, "team-1")
                    .await,
                expected
            );
        }

        // 4. Mattermost create_channel unreadable + bot not in team (named & default) + unreadable channel + DNS localhost!
        let mm_auth = ProjectAuth {
            id: Some(Uuid::new_v4()),
            auth_token: "mm-tok".to_owned(),
            auth_token_expires_at: None,
            workspace_project_id: "mm-t1".to_owned(),
            misc_data: json!({
                "serverUrl": base.replace("127.0.0.1", "localhost"),
                "teamId": "mm-t1"
            }),
            is_broken: false,
        };
        assert!(posts
            .create_channel(
                project_id,
                WorkspaceType::Mattermost,
                &mm_auth,
                "inc-1",
                false,
                Some("mm-t1")
            )
            .await
            .is_err_and(|e| e.reason.contains("could not read")));
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Mattermost', 'mm-t1', $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ou_crypto::encrypt("mm-tok", secret))
        .bind(mm_auth.misc_data.clone())
        .execute(&pool)
        .await?;
        let mut mm_post = BotPost::new(WorkspaceType::Mattermost, &blocks);
        let mm_cids = vec!["c-bad".to_owned()];
        let mm_cnames = vec!["ops".to_owned()];
        mm_post.channel_ids = &mm_cids;
        mm_post.channel_names = &mm_cnames;
        mm_post.team_id = Some("mm-t1");
        let mm_resp = posts.post(project_id, &mm_post).await;
        assert!(!mm_resp.errors.is_empty());

        // 5. Matrix create_channel missing room_id, invite already-in-room vs 403, empty room name!
        let mx_auth = ProjectAuth {
            id: Some(Uuid::new_v4()),
            auth_token: "mx-tok".to_owned(),
            auth_token_expires_at: None,
            workspace_project_id: "matrix.test".to_owned(),
            misc_data: json!({ "homeserverUrl": base }),
            is_broken: false,
        };
        assert!(posts
            .create_channel(
                project_id,
                WorkspaceType::Matrix,
                &mx_auth,
                "inc-1",
                true,
                None
            )
            .await
            .is_err_and(|e| e.reason.contains("did not say which room")));
        mode.store(1, Ordering::SeqCst);
        posts
            .invite(
                WorkspaceType::Matrix,
                &mx_auth,
                "!r:matrix.test",
                "@u:matrix.test",
            )
            .await?;
        mode.store(0, Ordering::SeqCst);
        assert!(posts
            .invite(
                WorkspaceType::Matrix,
                &mx_auth,
                "!r:matrix.test",
                "@u:matrix.test"
            )
            .await
            .is_err());

        // 6. Teams assert_can_post_in_teams + missing teamId + chat not connected + Mattermost/Matrix missing server URL + Matrix empty room!
        let teams_null_misc = ProjectAuth {
            id: Some(Uuid::new_v4()),
            auth_token: "t-tok".to_owned(),
            auth_token_expires_at: None,
            workspace_project_id: "tenant-1".to_owned(),
            misc_data: Value::Null,
            is_broken: false,
        };
        assert!(posts.assert_can_post_in_teams(&teams_null_misc).is_err());
        let teams_no_bot = ProjectAuth {
            misc_data: json!({}),
            ..teams_null_misc.clone()
        };
        assert!(posts
            .assert_can_post_in_teams(&teams_no_bot)
            .is_err_and(|e| e.contains("Bot ID")));
        let teams_no_tenant = ProjectAuth {
            workspace_project_id: String::new(),
            misc_data: json!({"botId": "b1"}),
            ..teams_null_misc.clone()
        };
        assert!(posts
            .assert_can_post_in_teams(&teams_no_tenant)
            .is_err_and(|e| e.contains("Tenant ID")));
        let posts_no_app = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc));
        let teams_good_misc = ProjectAuth {
            misc_data: json!({"botId": "b1"}),
            ..teams_null_misc
        };
        assert!(posts_no_app
            .assert_can_post_in_teams(&teams_good_misc)
            .is_err_and(|e| e.contains("Microsoft Teams app is not set up")));

        // Seed Teams token & post without team_id (channel_names & channel_ids) and unconnected chat_id!
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'MicrosoftTeams', 'tenant-1', $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ou_crypto::encrypt("teams-tok", secret))
        .bind(json!({"botId": "b1", "serviceUrl": base}))
        .execute(&pool)
        .await?;
        let mut t_post_names = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
        let t_names = vec!["General".to_owned()];
        t_post_names.channel_names = &t_names;
        let r_tn = posts.post(project_id, &t_post_names).await;
        assert!(r_tn
            .errors
            .first()
            .is_some_and(|e| e.error.contains("Team ID is required")));

        let mut t_post_ids = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
        let t_ids = vec!["19:ch@thread".to_owned()];
        t_post_ids.channel_ids = &t_ids;
        let r_ti = posts.post(project_id, &t_post_ids).await;
        assert!(r_ti
            .errors
            .first()
            .is_some_and(|e| e.error.contains("Team ID is required")));

        let mut t_post_chat = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
        let t_chats = vec!["19:unknown-chat@thread.v2".to_owned()];
        t_post_chat.chat_ids = &t_chats;
        let r_tc = posts.post(project_id, &t_post_chat).await;
        assert!(r_tc
            .errors
            .first()
            .is_some_and(|e| e.error.contains("not connected")));

        // Matrix post with empty room name & missing homeserverUrl + Mattermost missing serverUrl
        let mx_empty_auth = ProjectAuth {
            misc_data: json!({}),
            ..mx_auth.clone()
        };
        assert!(matrix_server(&mx_empty_auth).is_err());
        let mm_empty_auth = ProjectAuth {
            misc_data: json!({}),
            ..mm_auth
        };
        assert!(mattermost_server(&mm_empty_auth).is_err());
        assert!(posts
            .create_channel(
                project_id,
                WorkspaceType::Matrix,
                &mx_auth,
                "   ",
                false,
                None
            )
            .await
            .is_err());

        srv.abort();
        Ok(())
    }
}
