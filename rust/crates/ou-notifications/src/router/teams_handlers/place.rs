//! The conversation an activity came from, for the bot to answer in (Node's
//! `MicrosoftTeamsActionAnswer`, `MicrosoftTeamsReplies` and `MicrosoftTeamsConnectPrompt`).
//!
//! An answer that cannot be sent is logged and no more: the activity was handled, and Teams
//! delivers one again that failed.

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES;
use serde_json::Value;
use uuid::Uuid;

use super::card_project::draw_for;
use super::messages::TeamsMessage;
use super::{extract_team_from_activity, teams_reply_token};
use crate::chat_answers::{connect_prompt, ChatAnswer};
use crate::chat_members::ChatRefusal;
use crate::connect_requests::{
    connect_link, ConnectLink, ConnectPress, WorkspaceConnectRequestData,
    WorkspaceConnectRequestTeamsPlace,
};
use crate::router::workspace_common::{database_of, name_of_one_of, product_name_of};
use crate::router::NotificationRouterState;
use crate::teams::answer_card::{answer_card, CardLink};
use crate::teams::{MicrosoftTeamsClient, TeamsError, TeamsMember};

/// Where the bot answers somebody.
pub(super) struct TeamsPlace<'a> {
    state: &'a NotificationRouterState,
    message: &'a TeamsMessage,
    pub(super) teams: &'a MicrosoftTeamsClient,
    pub(super) service_url: String,
    pub(super) token: String,
    /// The project that what is shown is of, once it is known: the buttons carry it.
    pub(super) project_id: Option<Uuid>,
}

impl<'a> TeamsPlace<'a> {
    /// None where the bot cannot answer: it is not signed in, or the activity names no
    /// conversation.
    pub(super) async fn of(
        state: &'a NotificationRouterState,
        message: &'a TeamsMessage,
    ) -> Option<Self> {
        let teams = state.teams_client.as_deref()?;
        if message.conversation_id().is_empty() {
            return None;
        }
        let Some(token) = teams_reply_token(state, teams).await else {
            tracing::warn!("No Microsoft Teams bot token to answer with.");
            return None;
        };
        let service_url = teams
            .service_url_of(message.service_url())
            .inspect_err(
                |error| tracing::warn!(%error, "Microsoft Teams gave no address to answer at."),
            )
            .ok()?;
        Some(Self {
            state,
            message,
            teams,
            service_url,
            token,
            project_id: None,
        })
    }

    /// The card with its project on its buttons.
    fn drawn(&self, card: &Value) -> Value {
        let mut card = card.clone();
        if let Some(project_id) = self.project_id {
            draw_for(&mut card, project_id);
        }
        card
    }

    /// Posts a card. `summary` is what the list of chats says of it.
    async fn post(&self, card: &Value, summary: Option<&str>) -> Result<(), TeamsError> {
        self.teams
            .send_card(
                &self.service_url,
                self.message.conversation_id(),
                &self.token,
                &self.drawn(card),
                summary,
            )
            .await
            .map(drop)
    }

    /// Posts a card as it is; whether Teams took it.
    pub(super) async fn show(&self, card: &Value, summary: Option<&str>) -> bool {
        let posted = self.post(card, summary).await;
        if let Err(error) = &posted {
            tracing::warn!(%error, "An answer was not posted in Microsoft Teams.");
        }
        posted.is_ok()
    }

    /// Answers whoever sent the message, with `links` under it.
    pub(super) async fn answer(&self, answer: &ChatAnswer, links: &[CardLink]) -> bool {
        let card = answer_card(&answer.markdown, self.message.sender().as_ref(), links);
        self.show(&card, Some(&answer.text)).await
    }

    pub(super) async fn say(&self, text: &str) -> bool {
        self.answer(&ChatAnswer::plain(text), &[]).await
    }

    /// Tells why something was not done. Whoever has not connected their account is asked to
    /// connect it for `press`, in `project_id` or else in the first the organization has.
    pub(super) async fn refuse(
        &self,
        refusal: &ChatRefusal,
        press: &ConnectPress,
        project_id: Option<Uuid>,
    ) -> bool {
        match refusal {
            ChatRefusal::NotConnected => self.ask_to_connect(press, project_id).await,
            ChatRefusal::Said(why) | ChatRefusal::Unavailable(why) => self.say(why).await,
        }
    }

    async fn ask_to_connect(&self, press: &ConnectPress, project_id: Option<Uuid>) -> bool {
        let projects = self.message.projects.as_deref().unwrap_or_default();
        let Some((pool, _)) = database_of(self.state) else {
            return false;
        };
        let Some(project_id) = project_id.or_else(|| projects.first().copied()) else {
            return false;
        };
        // An account is connected in each project on its own, so it is said which.
        let project_name = name_of_one_of(pool, projects, project_id).await;
        let link = self.link_to_connect(press, project_id).await;
        let prompt = connect_prompt(
            WorkspaceType::MicrosoftTeams,
            press,
            &link,
            product_name_of(self.state),
            project_name.as_deref(),
        );
        let button: Vec<CardLink> = link.url().map(CardLink::to_connect).into_iter().collect();
        self.answer(&prompt, &button).await
    }

    /// Where whoever sent the message connects their account in a project, for `press`.
    pub(super) async fn link_to_connect(
        &self,
        press: &ConnectPress,
        project_id: Uuid,
    ) -> ConnectLink {
        let workspace = WorkspaceType::MicrosoftTeams;
        let optional = |text: Option<&str>| text.map(str::to_owned);
        let request = WorkspaceConnectRequestData {
            workspace_type: workspace.as_str().to_owned(),
            project_id: project_id.to_string(),
            workspace_user_id: self.message.sender_id().to_owned(),
            purpose: press.purpose.clone(),
            pending_action: press.pending_action.clone(),
            again: press.again.clone(),
            slack: None,
            teams: Some(WorkspaceConnectRequestTeamsPlace {
                service_url: self.service_url.clone(),
                conversation_id: self.message.conversation_id().to_owned(),
                conversation_type: optional(self.message.text_at("/conversation/conversationType")),
                tenant_id: optional(Some(self.message.tenant_id())),
                user_teams_id: optional(self.message.text_at("/from/id")),
                user_name: optional(self.message.text_at("/from/name")),
            }),
        };
        let dashboard_url = self.state.broken_notice.dashboard_url.as_deref();
        let cache = self.state.cache.as_deref();
        connect_link(cache, dashboard_url, workspace, request).await
    }

    /// Shows that the bot is on it, for what takes a moment.
    pub(super) async fn show_typing(&self) {
        let _ = self
            .teams
            .send_typing(
                &self.service_url,
                self.message.conversation_id(),
                &self.token,
            )
            .await;
    }

    /// Posts the form that `build` makes for a size: the largest that Teams takes.
    pub(super) async fn post_form(
        &self,
        summary: &str,
        build: impl Fn(usize) -> Value,
    ) -> Result<(), TeamsError> {
        let [largest, smaller @ ..] = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES;
        let mut card = build(largest);
        let mut posted = self.post(&card, Some(summary)).await;
        for budget in smaller {
            if !posted.as_ref().is_err_and(TeamsError::is_message_too_large) {
                break;
            }
            let next = build(budget);
            if next != card {
                card = next;
                posted = self.post(&card, Some(summary)).await;
            }
        }
        posted
    }

    /// Draws the card whose button was pressed again as `card`; whether Teams did.
    pub(super) async fn replace_pressed_card(&self, card: &Value, summary: &str) -> bool {
        let Some(card_id) = self.message.text_at("/replyToId") else {
            return false;
        };
        let card = self.drawn(card);
        let replaced = self.teams.update_card(
            &self.service_url,
            self.message.conversation_id(),
            card_id,
            &self.token,
            &card,
            Some(summary),
        );
        replaced
            .await
            .inspect_err(
                |error| tracing::debug!(%error, "Microsoft Teams did not draw a card again."),
            )
            .is_ok()
    }

    /// Takes away the card whose button was pressed, so that nobody presses it again.
    pub(super) async fn remove_pressed_card(&self) {
        let Some(card_id) = self.message.text_at("/replyToId") else {
            return;
        };
        let removed = self.teams.delete_activity(
            &self.service_url,
            self.message.conversation_id(),
            card_id,
            &self.token,
        );
        if let Err(error) = removed.await {
            tracing::debug!(%error, "A used card was not removed from Microsoft Teams.");
        }
    }

    /// Who somebody the message mentions is. Teams answers for the members of the team, or of
    /// the chat.
    pub(super) async fn member(&self, id: &str) -> Option<TeamsMember> {
        let conversation = self
            .message
            .text_at("/channelData/team/id")
            .unwrap_or(self.message.conversation_id());
        self.teams
            .conversation_member(&self.service_url, conversation, id, &self.token)
            .await
            .inspect_err(
                |error| tracing::debug!(%error, "Microsoft Teams did not tell who a mentioned person is."),
            )
            .ok()
    }

    /// The team's id in Microsoft Graph, which a post to one of its channels names it by.
    pub(super) async fn graph_team_id(&self) -> Option<String> {
        let (team, graph_id, _) = extract_team_from_activity(&self.message.activity)?;
        if graph_id.is_some() {
            return graph_id;
        }
        self.teams
            .fetch_team_details(Some(&self.service_url), &team, &self.token)
            .await
            .inspect_err(
                |error| tracing::debug!(%error, "Microsoft Teams did not tell which team this is."),
            )
            .ok()?
            .aad_group_id
    }
}
