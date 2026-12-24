//! Nothing is sent to people for a project that an admin of the server blocked (#17186). The
//! paid channels are asked at their own gate; every other message asks here, those of the
//! on-call pages that have a sender of their own among them. A push is not sent either while push
//! is turned off for the whole server (#17958).

use super::{ChannelDeliveryOutcome, ChannelDispatcher, NotificationAbout};
use ou_delivery_ledger::{DeliveryChannel, DeliveryOutcome};
use ou_notifications::blocked_projects::{refusal, BlockedProjectCache};
use ou_notifications::push_switch::push_refusal;
use std::sync::{Arc, LazyLock};

/// What this server read last of each project. A dispatcher is built for each job, so they
/// share it.
static KEPT_ANSWERS: LazyLock<Arc<BlockedProjectCache>> = LazyLock::new(Arc::default);

pub(super) fn kept_answers() -> Arc<BlockedProjectCache> {
    Arc::clone(&KEPT_ANSWERS)
}

/// How a message on `channel` is called where it says why it was not sent, as Node called it.
fn message_name(channel: DeliveryChannel) -> String {
    match channel {
        DeliveryChannel::Slack | DeliveryChannel::MicrosoftTeams | DeliveryChannel::Mattermost => {
            format!("{} message", channel.name())
        }
        DeliveryChannel::CustomChannel => "Custom Channel".to_string(),
        _ => channel.name().to_string(),
    }
}

impl ChannelDispatcher {
    /// What a message on `channel` comes to for a project that an admin blocked: it is not
    /// sent, and the on-call page it belongs to says why. `None` when it may be sent, also when
    /// whether the project is blocked cannot be told.
    pub async fn refuse_for_blocked_project(
        &self,
        channel: DeliveryChannel,
        about: &NotificationAbout,
    ) -> Option<ChannelDeliveryOutcome> {
        let reason = self.blocked_project_reason(channel, about).await?;
        Some(self.not_sent(channel, about, &reason).await)
    }

    /// What a push comes to that may not be sent, for a project that an admin blocked or while
    /// push is turned off for the whole server: the on-call page it belongs to says why. `None`
    /// when it may be sent. Every sender of a push asks here first.
    pub async fn refuse_forbidden_push(
        &self,
        about: &NotificationAbout,
    ) -> Option<ChannelDeliveryOutcome> {
        let channel = DeliveryChannel::Push;
        if let Some(refused) = self.refuse_for_blocked_project(channel, about).await {
            return Some(refused);
        }
        let reason = push_refusal(&self.pool).await?;
        Some(self.not_sent(channel, about, &reason).await)
    }

    /// Why nothing may be sent on `channel` for the project of `about`, for a sender that writes
    /// down itself what became of its message.
    pub(super) async fn blocked_project_reason(
        &self,
        channel: DeliveryChannel,
        about: &NotificationAbout,
    ) -> Option<String> {
        let project_id = about.project_id?.to_string();
        refusal(
            &self.blocked_projects,
            self.records.as_ref(),
            &message_name(channel),
            Some(&project_id),
            None,
        )
        .await
    }

    /// A message that never reaches its sender, and why. OneUptime Health > Delivery counts it
    /// as not sent, with no time of its own, as no provider was asked.
    pub(super) async fn not_sent(
        &self,
        channel: DeliveryChannel,
        about: &NotificationAbout,
        reason: &str,
    ) -> ChannelDeliveryOutcome {
        let mut delivery = self.start_delivery(channel, about);
        self.record_not_sent(&mut delivery, about.user_on_call_log_timeline_id, reason)
            .await;
        delivery.end_untimed(DeliveryOutcome::NotSent);
        ChannelDeliveryOutcome {
            sent: false,
            log_status: "Error".to_string(),
            status_message: reason.to_string(),
            provider_id: None,
            cost_cents: 0,
        }
    }
}
