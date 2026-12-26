//! The messages Microsoft Teams delivers to the bot: a card's form somebody sent, what people
//! type to the bot, and all they say to each other where it is, which is not for it.

use std::sync::Arc;
use std::time::Duration;

use ou_db_pg::PgService;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use super::card_project::drawn_for;
use super::commands::answer_typed_message;
use super::place::TeamsPlace;
use super::{
    answer_teams_press, capture_chat_from_bot_activity, capture_team_from_bot_activity,
    chat_type_from_activity, teams_action_of, teams_press_of,
};
use crate::chat_answers::ChatAnswer;
use crate::chat_members::{connected_projects, ChatRefusal, ChatWorkspace};
use crate::remediation_approval::SUBMIT_APPROVE_REMEDIATION;
use crate::router::NotificationRouterState;
use crate::teams::answer_card::{answer_card, CardMention};

/// How long a message is remembered as taken: Teams sends one again within seconds.
const DELIVERY_KEPT_FOR: Duration = Duration::from_secs(10 * 60);

/// What Teams delivered to the bot, and where from.
#[derive(Debug, Clone)]
pub(super) struct TeamsMessage {
    pub(super) activity: Arc<Value>,
    /// Where Teams takes the bot's answers.
    pub(super) service_url: Option<String>,
    /// The projects the organization is connected to, the last connected first.
    pub(super) projects: Result<Vec<Uuid>, ChatRefusal>,
    /// The project of the card it was sent with, or the one chosen for it.
    pub(super) project_id: Option<Uuid>,
}

impl TeamsMessage {
    /// `claimed_service_url` is the address the activity's token names, for one that has none.
    pub(super) async fn read(
        pool: &PgPool,
        activity: Value,
        claimed_service_url: Option<&str>,
    ) -> Self {
        let mut message = Self {
            project_id: drawn_for(&activity),
            activity: Arc::new(activity),
            service_url: claimed_service_url.map(str::to_owned),
            projects: Ok(Vec::new()),
        };
        if let Some(service_url) = message.text_at("/serviceUrl") {
            message.service_url = Some(service_url.to_owned());
        }
        message.projects = connected_projects(pool, message.workspace()).await;
        message
    }

    pub(super) fn text_at(&self, pointer: &str) -> Option<&str> {
        self.activity
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    }

    /// The Microsoft 365 organization it came from.
    pub(super) fn tenant_id(&self) -> &str {
        self.text_at("/conversation/tenantId")
            .or_else(|| self.text_at("/channelData/tenant/id"))
            .unwrap_or_default()
    }

    pub(super) fn workspace(&self) -> ChatWorkspace<'_> {
        ChatWorkspace::MicrosoftTeams(self.tenant_id())
    }

    pub(super) fn conversation_id(&self) -> &str {
        self.text_at("/conversation/id").unwrap_or_default()
    }

    /// Whoever sent it, by the id a connected account is kept under.
    pub(super) fn sender_id(&self) -> &str {
        self.text_at("/from/aadObjectId")
            .or_else(|| self.text_at("/from/id"))
            .unwrap_or_default()
    }

    /// Whoever sent it, for an answer to mention, so that Teams tells them.
    pub(super) fn sender(&self) -> Option<CardMention> {
        CardMention::new(self.text_at("/from/id")?, self.text_at("/from/name")?)
    }

    /// The card that answers whoever sent it.
    pub(super) fn answer_card(&self, answer: &ChatAnswer) -> Value {
        answer_card(&answer.markdown, self.sender().as_ref(), &[])
    }

    /// "personal", "groupChat" or "channel".
    pub(super) fn conversation_type(&self) -> &str {
        self.text_at("/conversation/conversationType")
            .unwrap_or_default()
    }

    /// Whether it was written in a chat, rather than in a team's channel.
    pub(super) fn is_in_a_chat(&self) -> bool {
        chat_type_from_activity(&self.activity).is_some()
    }

    pub(super) fn service_url(&self) -> Option<&str> {
        self.service_url.as_deref()
    }

    /// Whether the bot wrote it: it would answer itself without end.
    fn is_the_bots_own(&self) -> bool {
        let sender = self.text_at("/from/id");
        self.text_at("/from/role") == Some("bot")
            || (sender.is_some() && sender == self.text_at("/recipient/id"))
    }

    /// Whether it is for the bot: a card's form, a message in the chat somebody has with it, or
    /// one that mentions it. Teams delivers every message of the channels and the group chats
    /// the bot is in, and what people say to each other there is not answered (#4768).
    fn is_for_the_bot(&self) -> bool {
        if teams_press_of(&self.activity).is_some() || self.conversation_type() == "personal" {
            return true;
        }
        let Some(bot) = self.text_at("/recipient/id") else {
            return false;
        };
        self.activity
            .get("entities")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|entity| entity.get("type").and_then(Value::as_str) == Some("mention"))
            .any(|mention| mention.pointer("/mentioned/id").and_then(Value::as_str) == Some(bot))
    }

    /// Whether it was not delivered before. Teams sends one again whose first delivery was slow
    /// or failed, under the same id.
    pub(super) async fn is_first_delivery(&self, state: &NotificationRouterState) -> bool {
        let Some(id) = self.text_at("/id") else {
            return true;
        };
        let key = format!(
            "microsoft-teams-inbound-activity-{}|{id}",
            self.conversation_id()
        );
        state
            .seen_teams_messages
            .is_first(state.cache.as_deref(), &key, DELIVERY_KEPT_FOR)
            .await
    }
}

/// Takes a message (`MicrosoftTeams.handleBotMessageActivity`): keeps the team or the chat it
/// was written in, and answers it once when it is for the bot.
pub(super) async fn take_teams_message(
    state: &Arc<NotificationRouterState>,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage,
) {
    if message.is_the_bots_own() {
        return;
    }
    let (tenant_id, activity) = (message.tenant_id(), message.activity.as_ref());
    let service_url = message.service_url();
    if message.conversation_type() == "channel" {
        capture_team_from_bot_activity(state, pool, tenant_id, activity, service_url, true).await;
    } else if message.is_in_a_chat() {
        capture_chat_from_bot_activity(state, pool, tenant_id, activity, service_url, true).await;
    }
    if !message.is_for_the_bot() || !message.is_first_delivery(state).await {
        return;
    }
    if teams_press_of(activity).is_some() {
        answer_teams_form(state, pool, service, message).await;
    } else {
        answer_typed_message(state, message).await;
    }
}

/// Answers an Adaptive Card's `Action.Submit` in the conversation: a press of the card's
/// button, which Node routed to the invoke handler.
async fn answer_teams_form(
    state: &Arc<NotificationRouterState>,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage,
) {
    let Some(press) = teams_press_of(&message.activity) else {
        return;
    };
    let Some(card) = answer_teams_press(state, pool, service, message, press).await else {
        return;
    };
    let Some(place) = TeamsPlace::of(state, message).await else {
        return;
    };
    place.show(&card, None).await;
    // A sent remediation approval's card is taken away, so that nobody presses it again.
    if teams_action_of(press) == Some(SUBMIT_APPROVE_REMEDIATION) {
        place.remove_pressed_card().await;
    }
}
