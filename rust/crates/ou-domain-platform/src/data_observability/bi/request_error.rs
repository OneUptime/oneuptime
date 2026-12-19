//! A BI tool's answer that was an error (Node's `Bi/BiRequestError.ts`, at `9d77202ce4e`): its
//! message names the tool and the status, and the status is kept, so a reader can tell a refusal
//! (401, 403), a thing gone (404) and a limit (429) apart - with how long the tool asked to wait
//! before the next request, where it said (`Retry-After`).

use std::fmt;

/// A BI tool's answer that was an error (`BiRequestError`), or a request that got none (Node's
/// plain `Error`: the tool could not be reached, or its answer could not be read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiRequestError {
    /// What went wrong, naming the tool and the status: "Power BI answered 403: Forbidden".
    pub message: String,
    /// The answer's status; none for a request that got no answer.
    pub status_code: Option<u16>,
    /// The wait the answer's `Retry-After` asked for; none when it named none.
    pub retry_after_ms: Option<u64>,
}

impl BiRequestError {
    /// An answer of `status_code`, saying `message`.
    pub fn answered(
        message: impl Into<String>,
        status_code: u16,
        retry_after_ms: Option<u64>,
    ) -> Self {
        Self {
            message: message.into(),
            status_code: Some(status_code),
            retry_after_ms,
        }
    }

    /// A request that got no answer, saying why.
    pub fn unanswered(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status_code: None,
            retry_after_ms: None,
        }
    }

    /// Whether the tool asked for fewer requests (429).
    pub fn is_too_many_requests(&self) -> bool {
        self.status_code == Some(429)
    }
}

impl fmt::Display for BiRequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BiRequestError {}
