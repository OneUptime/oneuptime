//! Why a request got no answer, in words for whoever reads a log, the line of a page or a check.
//!
//! They name no address: that of a phone, a browser or a webhook is its secret, and that of the
//! outbound proxy is for the administrator alone. What the network said is in the server's log.

use std::error::Error as StdError;

use ou_http_kit::{refused_tunnel, unanswered_code, ProxyConfig, TunnelRefused};
use thiserror::Error;

use crate::messaging_push::{certificate_refusal_of, CertificateRefusal};

/// Why a request got no answer, as the end of a sentence about whoever was asked.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WhyNoAnswer {
    /// HTTP does not carry its address or one of its headers.
    #[error("the request cannot be sent as it is written")]
    NotARequest,
    /// The outbound proxy wants another user name or password.
    #[error("the outbound proxy answered 407 and did not accept the user name and password it was given")]
    ProxyLogin,
    /// There was no connection to the outbound proxy, or its setting cannot be used.
    #[error("the outbound proxy could not be reached")]
    ProxyNotReached,
    /// The outbound proxy let nothing through, and answered this, where that is known.
    #[error("the outbound proxy {}did not open a connection to it", answered(.0.as_ref()))]
    ProxyRefused(Option<TunnelRefused>),
    /// Nobody has this host name.
    #[error("its host name was not found")]
    NameNotFound,
    /// The DNS server did not say who has this host name.
    #[error("its host name could not be looked up")]
    NameNotLookedUp,
    /// Nobody listens there.
    #[error("the connection was refused")]
    ConnectionRefused,
    /// Its certificate was refused.
    #[error("{}", certificate_words(.0))]
    Certificate(CertificateRefusal),
    /// It took too long.
    #[error("it did not answer in time")]
    NotInTime,
    /// There was no connection, for another reason.
    #[error("it could not be connected to")]
    NotConnected,
    /// The connection ended before the answer did.
    #[error("the connection broke off")]
    BrokenOff,
}

fn answered(refused: Option<&TunnelRefused>) -> String {
    refused
        .map(|refused| format!("answered {} and ", refused.answer()))
        .unwrap_or_default()
}

fn certificate_words(refusal: &CertificateRefusal) -> String {
    match refusal {
        CertificateRefusal::Untrusted => {
            "its certificate is self-signed, or signed by a CA that is not trusted".to_owned()
        }
        CertificateRefusal::Expired => "its certificate has expired".to_owned(),
        CertificateRefusal::NotYetValid => "its certificate is not valid yet".to_owned(),
        CertificateRefusal::ForAnotherHost => "its certificate is for another host name".to_owned(),
        CertificateRefusal::NotVerified(code) => {
            format!("its certificate could not be verified ({code})")
        }
    }
}

impl WhyNoAnswer {
    /// Why the request that failed with `error` got no answer.
    pub fn of(error: &reqwest::Error) -> Self {
        if error.is_builder() {
            return Self::NotARequest;
        }
        if let Some(why) = Self::of_the_proxy(error) {
            return why;
        }
        if let Some(refusal) = certificate_refusal_of(error) {
            return Self::Certificate(refusal);
        }
        let code = unanswered_code(error);
        let is = |name: &str| code.as_ref().is_some_and(|code| *code == name);
        if is("ENOTFOUND") {
            Self::NameNotFound
        } else if is("EAI_AGAIN") {
            Self::NameNotLookedUp
        } else if is("ECONNREFUSED") {
            Self::ConnectionRefused
        } else if is("ETIMEDOUT") || error.is_timeout() {
            Self::NotInTime
        } else if error.is_connect() {
            Self::NotConnected
        } else {
            Self::BrokenOff
        }
    }

    /// Whether whoever was asked may have done it all the same.
    pub(crate) const fn may_have_been_taken(&self) -> bool {
        matches!(self, Self::NotInTime | Self::BrokenOff)
    }

    /// How the outbound proxy stopped the request, if it was the proxy.
    fn of_the_proxy(error: &reqwest::Error) -> Option<Self> {
        // The words of the client that opens a tunnel through a proxy, for an https address.
        let first: &(dyn StdError + 'static) = error;
        let tunnel = std::iter::successors(Some(first), |&cause| cause.source())
            .find_map(|cause| Some(cause.to_string().strip_prefix("tunnel error: ")?.to_owned()));
        if let Some(words) = tunnel {
            return Some(match words.as_str() {
                "proxy authorization required" => Self::ProxyLogin,
                "failed to create underlying connection" => Self::ProxyNotReached,
                _ => Self::ProxyRefused(refused_tunnel(error)),
            });
        }
        // For an http address, the proxy is the only one that is connected to.
        let url = error.url().filter(|url| url.scheme() == "http")?;
        let goes_directly = matches!(ProxyConfig::of_process().proxy_for(url), Ok(None));
        (error.is_connect() && !goes_directly).then_some(Self::ProxyNotReached)
    }
}

/// What is said of `who`, who was asked and gave no answer: "Telegram could not be reached: the
/// connection was refused."
pub(crate) fn not_reached(who: &str, error: reqwest::Error) -> String {
    let why = WhyNoAnswer::of(&error);
    tracing::warn!(who, error = ?error.without_url(), "a request got no answer");
    not_reached_line(who, &why)
}

/// What [`not_reached`] says.
pub(crate) fn not_reached_line(who: &str, why: &WhyNoAnswer) -> String {
    format!("{who} could not be reached: {why}.")
}

/// What follows the line of a message that may have arrived.
pub(crate) const MAY_HAVE_BEEN_SENT: &str = " The message may have been sent all the same.";

/// [`not_reached`] of a message, which says so where it may have been sent all the same.
pub(crate) fn message_not_reached(who: &str, error: reqwest::Error) -> String {
    let may_be_there = WhyNoAnswer::of(&error).may_have_been_taken();
    let mut words = not_reached(who, error);
    if may_be_there {
        words.push_str(MAY_HAVE_BEEN_SENT);
    }
    words
}
