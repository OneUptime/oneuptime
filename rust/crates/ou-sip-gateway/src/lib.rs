//! OneUptime's SIP voice gateway (`oneuptime/sip-voice-gateway`): on-call
//! phone calls over your own SIP PBX, with offline speech, for self-hosted
//! and air-gapped installs. A port of the Node.js gateway it replaced
//! (`git show 2fae7894402:packages/SipVoiceGateway`), module for module:
//!
//! - [`client`]: the SIP user agent client for outbound calls (UDP, TCP, TLS
//!   with your own CA, MD5 and SHA-256 Digest), and the bridged legs of
//!   inbound calls;
//! - [`rtp`], [`g711`], [`srtp`], [`sdp`]: RTP with G.711 PCMU and PCMA in
//!   20 ms frames, SDES-SRTP as `SIP_SRTP_MODE` says, and SDP;
//! - [`goertzel`]: keypad answers in the audio, beside RFC 4733 events, with
//!   barge-in (1 acknowledges, 2 escalates, 3 resolves, as the app's action
//!   links say);
//! - [`inbound`], [`webhook`] and [`registrar`]: inbound calls for Incoming
//!   Call Policies, how OneUptime is asked what to do with them, and the
//!   trunk's registration;
//! - [`tts`]: Piper, eSpeak-NG, or a tone;
//! - [`server`]: the signed control API the app calls.

pub mod callbacks;
mod calls;
pub mod client;
pub mod config;
pub mod digest;
pub mod g711;
pub mod goertzel;
mod in_call;
pub mod inbound;
pub mod js;
mod leg;
mod other_end;
mod own_pbx;
pub mod registrar;
pub mod rtp;
pub mod sdp;
pub mod server;
pub mod sip_message;
mod sound;
pub mod srtp;
pub mod talk;
mod transaction;
pub mod transport;
pub mod tts;
mod way;
pub mod webhook;

pub use callbacks::{sign_gateway_body, verify_gateway_signature, SIGNATURE_HEADER};
pub use config::{run, GatewaySettings};
pub use transaction::SipTimers;

/// What went wrong, in the words the Node.js gateway used where it had them.
#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("{0}")]
    Message(String),
    /// A TLS certificate the gateway refused, with OpenSSL's code for why.
    #[error("{message}")]
    Certificate { code: &'static str, message: String },
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

#[cfg(any(test, feature = "testkit"))]
impl GatewayError {
    /// OpenSSL's code for a refused certificate (`UNABLE_TO_VERIFY_LEAF_SIGNATURE`).
    pub fn certificate_code(&self) -> Option<&'static str> {
        match self {
            Self::Certificate { code, .. } => Some(code),
            _ => None,
        }
    }
}
