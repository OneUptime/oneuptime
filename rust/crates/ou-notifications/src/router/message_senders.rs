//! What a test message of the server itself goes out through.

use std::sync::Arc;

use super::NotificationRouterState;
use crate::telephony_config::{SentThrough, ServerTelephonyConfig};
use crate::twilio_numbers::TwilioNumbers;
use crate::voice_sms::{ProviderOwner, Sender, TwilioAccount, TwilioClient, TwilioSender};

/// What an SMS to `to`, or a call, goes out through on the server's own settings.
pub(super) fn servers_sender(
    state: &NotificationRouterState,
    server: &ServerTelephonyConfig,
    to: &str,
    is_call: bool,
) -> Result<Sender, String> {
    let (SentThrough::Twilio, Some(stand_in)) = (server.channel(is_call), &state.twilio_client)
    else {
        return server.sender(to, is_call, None);
    };
    Ok(Sender::Twilio(Box::new(TwilioSender {
        account: TwilioAccount {
            owner: ProviderOwner::Server,
            account_sid: stand_in.account_sid.clone(),
            auth_token: stand_in.auth_token.clone(),
            numbers: TwilioNumbers {
                primary: Some(stand_in.from_number.clone()),
                ..TwilioNumbers::default()
            },
            call_voice: None,
        },
        from: stand_in.from_number.clone(),
    })))
}

/// What asks Twilio for `sender`.
pub(super) fn twilio_client(
    state: &NotificationRouterState,
    sender: &TwilioSender,
) -> Arc<TwilioClient> {
    match &state.twilio_client {
        Some(stand_in) if sender.account.owner == ProviderOwner::Server => Arc::clone(stand_in),
        _ => Arc::new(sender.client(state.twilio_api_base_url_override.clone())),
    }
}
