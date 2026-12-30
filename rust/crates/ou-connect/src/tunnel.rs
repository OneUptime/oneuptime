//! What the outbound proxy answers when it is asked to open a connection to a server (`CONNECT`).
//! The library of an HTTP client asks it, and of a refusal keeps only whether its status was
//! `407`. The connection to the proxy sees the others go by.

use http::StatusCode;
use std::error::Error;
use std::fmt;
use std::io;

/// How the proxy is asked.
const ASKS: &[u8] = b"CONNECT ";

/// How much of an answer tells its status: `HTTP/1.1 403`.
const UP_TO_THE_STATUS: usize = 12;

/// The outbound proxy opened no connection to the server of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TunnelRefused {
    status: StatusCode,
}

impl TunnelRefused {
    /// The one inside `error`, if it is one.
    pub fn inside<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a Self> {
        error.downcast_ref::<io::Error>()?.get_ref()?.downcast_ref()
    }

    /// What the proxy answered: `403 Forbidden`. The words are the standard's, as those of the
    /// proxy may say where it is.
    pub fn answer(&self) -> String {
        match self.status.canonical_reason() {
            Some(reason) => format!("{} {reason}", self.status.as_str()),
            None => self.status.as_str().to_string(),
        }
    }
}

impl fmt::Display for TunnelRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the outbound proxy answered {}", self.answer())
    }
}

impl Error for TunnelRefused {}

/// Whether a connection is to a proxy that was asked for one to a server, as far as what went
/// over it tells.
#[derive(Debug, Default)]
pub enum Tunnel {
    /// Nothing was sent.
    #[default]
    NotAsked,
    /// The proxy was asked, and this much of its answer is there.
    Asked(Vec<u8>),
    /// The answer was there, or something else was sent.
    Settled,
}

impl Tunnel {
    /// Whether [`Tunnel::received`] has to see what comes in next.
    pub fn is_asked(&self) -> bool {
        matches!(self, Self::Asked(_))
    }

    /// `bytes` are being sent.
    pub fn sending(&mut self, bytes: &[u8]) {
        if matches!(self, Self::NotAsked) && !bytes.is_empty() {
            *self = match bytes.starts_with(ASKS) {
                true => Self::Asked(Vec::new()),
                false => Self::Settled,
            };
        }
    }

    /// `bytes` came in.
    ///
    /// # Errors
    ///
    /// [`TunnelRefused`], if they say so with a status that the library does not keep.
    pub fn received(&mut self, bytes: &[u8]) -> io::Result<()> {
        let Self::Asked(answer) = self else {
            return Ok(());
        };
        let missing = UP_TO_THE_STATUS.saturating_sub(answer.len());
        answer.extend(bytes.iter().take(missing));
        if answer.len() < UP_TO_THE_STATUS {
            return Ok(());
        }
        let status = match answer.strip_prefix(b"HTTP/1.") {
            Some([b'0' | b'1', b' ', status @ ..]) => StatusCode::from_bytes(status).ok(),
            _ => None,
        };
        *self = Self::Settled;
        match status {
            None | Some(StatusCode::OK | StatusCode::PROXY_AUTHENTICATION_REQUIRED) => Ok(()),
            Some(status) => Err(io::Error::other(TunnelRefused { status })),
        }
    }
}
