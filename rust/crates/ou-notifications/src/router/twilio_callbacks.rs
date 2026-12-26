//! Whether Twilio signed a status or answering machine callback, as the server checks it
//! (Node `API/SMS.ts` and `API/Call.ts`): by an account the message or call can have gone out
//! on (`findTwilioAccountThatSigned`), each refusal logged (`TwilioCallbackRefusalLog`) and
//! counted for OneUptime Health, and each acceptance counted (`TwilioCallbackHealth`).
//!
//! The check is made where the Twilio accounts are read (`ou_domain_incidents::twilio`), a crate
//! that depends on this one, so the server hands it to the router as a
//! [`TwilioStatusCallbackChecks`]. Without one, a callback signed with any of the candidate auth
//! tokens is accepted, and nothing is counted.

use std::fmt;

use async_trait::async_trait;
use axum::http::HeaderMap;

use crate::voice_sms::mask_twilio_account_sid;

/// A callback Twilio makes about a message or a call (`TwilioCallbackKind`): each kind is logged
/// and counted on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TwilioStatusCallback {
    /// An SMS's delivery status (`/sms/status-callback/{sms_log_id}/{token}`).
    SmsStatus,
    /// How a call went (`/call/status-callback/{call_log_id}/{token}`).
    CallStatus,
    /// Whether voicemail answered a call (`/call/amd-callback/{call_log_id}/{token}`).
    CallAnsweringMachine,
}

impl TwilioStatusCallback {
    /// The kind, as the log names it (`TwilioCallbackKind`'s value).
    pub const fn kind(self) -> &'static str {
        match self {
            Self::SmsStatus => "SMS status callback",
            Self::CallStatus => "call status callback",
            Self::CallAnsweringMachine => "call answering machine callback",
        }
    }
}

/// A callback Twilio made about one of a project's messages or calls, as it reached the server.
#[derive(Debug, Clone, Copy)]
pub struct TwilioStatusCallbackRequest<'a> {
    pub callback: TwilioStatusCallback,
    /// The SMS or call log it is about.
    pub log_id: &'a str,
    /// The project the message or call went out for: none for one of the server's own.
    pub project_id: Option<&'a str>,
    pub headers: &'a HeaderMap,
    /// The path and query it was made at, as the server was given them (`originalUrl`).
    pub original_url: &'a str,
    /// The parameters it posted, in order, a parameter posted twice twice.
    pub params: &'a [(String, String)],
    /// What of its URL a log line leaves out: the log's callback token.
    pub url_secrets: &'a [&'a str],
}

/// The Twilio account that signed a callback: the one the message or call it is about went out on.
#[derive(Clone, PartialEq, Eq)]
pub struct TwilioSigner {
    pub account_sid: String,
    pub auth_token: String,
}

/// Not the auth token, nor the whole SID.
impl fmt::Debug for TwilioSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TwilioSigner")
            .field("account_sid", &mask_twilio_account_sid(&self.account_sid))
            .finish_non_exhaustive()
    }
}

/// Checks that Twilio signed a status or answering machine callback.
#[async_trait]
pub trait TwilioStatusCallbackChecks: Send + Sync {
    /// The account that signed it, of those the message or call can have gone out on: `Ok(None)`
    /// when none did, logged and counted with why; `Err` when the project's accounts could not be
    /// read, which the route answers with a 500 for Twilio to send the callback again.
    async fn signed_by(
        &self,
        request: TwilioStatusCallbackRequest<'_>,
    ) -> Result<Option<TwilioSigner>, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_callback_is_named_as_nodes_log_names_its_kind() {
        assert_eq!(
            TwilioStatusCallback::SmsStatus.kind(),
            "SMS status callback"
        );
        assert_eq!(
            TwilioStatusCallback::CallStatus.kind(),
            "call status callback"
        );
        assert_eq!(
            TwilioStatusCallback::CallAnsweringMachine.kind(),
            "call answering machine callback"
        );
    }
}
