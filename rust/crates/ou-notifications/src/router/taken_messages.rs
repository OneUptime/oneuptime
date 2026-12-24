//! What is written of an SMS or a call that a route sent, once its provider took it: on its log,
//! and on the notification of the page it was sent for.

use super::stores::NotificationDataStore;
use super::NotificationRouterState;
use crate::voice_sms::TakenMessage;

/// Whether a provider can report to this server what becomes of a message: it has an address for
/// the outside. Without one a message's log has no token, for nobody will show it.
pub(super) fn hears_back(state: &NotificationRouterState) -> bool {
    !state.twilio_public_base_url.trim().is_empty()
}

/// The status a message's log is written with, before the message is sent.
pub(super) fn status_before(is_call: bool) -> &'static str {
    if is_call {
        "Calling"
    } else {
        "Sending"
    }
}

/// A message that a route sent, and where that is written down.
#[derive(Debug, Clone, Copy)]
pub(super) struct SentMessage<'a> {
    pub(super) is_call: bool,
    pub(super) log_id: Option<&'a str>,
    /// The notification of the page it was sent for.
    pub(super) page: Option<&'a str>,
    /// What its project pays for it, when it pays.
    pub(super) cost_cents: Option<i32>,
}

impl SentMessage<'_> {
    /// Writes how it stands now that its provider took it. A report that was faster than the
    /// provider's answer says more, and stays.
    pub(super) async fn was_taken(&self, store: &dyn NotificationDataStore, taken: &TakenMessage) {
        if let Some(log_id) = self.log_id {
            self.write_on_log(store, log_id, taken).await;
        }
        let Some(page) = self.page else {
            return;
        };
        let message = &taken.page_message;
        let written = if taken.page_status == "Sent" {
            store
                .record_on_call_timeline_send_result(page, true, message)
                .await
        } else {
            // The call is over already, and its person did not pick it up.
            store
                .record_on_call_timeline_provider_report(page, taken.page_status, message)
                .await
        };
        if let Err(error) = written {
            tracing::warn!(%error, page, "Could not write on a page that its message was taken");
        }
    }

    async fn write_on_log(
        &self,
        store: &dyn NotificationDataStore,
        log_id: &str,
        taken: &TakenMessage,
    ) {
        let is_call = self.is_call;
        if let Some(id) = taken.provider_id.as_deref().map(str::trim) {
            let kept = match (id.is_empty(), is_call) {
                (true, _) => Ok(()),
                (false, true) => store.set_call_log_provider_call_id(log_id, id).await,
                (false, false) => store.set_sms_log_provider_message_id(log_id, id).await,
            };
            if let Err(error) = kept {
                tracing::warn!(%error, log_id, provider_id = id, "Could not keep the ID a provider gave a message");
            }
        }
        let (was, status) = (Some(status_before(is_call)), taken.log_status);
        let message = Some(taken.log_message.as_str());
        let moved = if is_call {
            store
                .move_call_log_status(log_id, was, status, message, None)
                .await
        } else {
            store
                .move_sms_log_status(log_id, was, status, message, None)
                .await
        };
        if let Err(error) = moved {
            tracing::warn!(%error, log_id, status, "Could not write on a message's log that it was taken");
        }
        let Some(cost_cents) = self.cost_cents else {
            return;
        };
        let priced = if is_call {
            store.set_call_log_cost(log_id, cost_cents).await
        } else {
            store.set_sms_log_cost(log_id, cost_cents).await
        };
        if let Err(error) = priced {
            tracing::warn!(%error, log_id, cost_cents, "Could not write on a message's log what it cost");
        }
    }
}
