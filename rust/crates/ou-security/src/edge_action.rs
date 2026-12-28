//! What the edge in front of the app did with a request (`EdgeAction.ts`).
//!
//! A firewall at the edge acts on a request before the app sees it. Every edge event OneUptime
//! imports says what it did in these words, whichever its product uses, so a rule, a case and a
//! search read one vocabulary.

use crate::log_parsers::js::{js_string_to_number, js_trim};
use crate::log_parsers::json::{js_to_string, JsValue};

/// What the edge did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdgeAction {
    /// Turned away: blocked, the connection closed, a challenge failed.
    Blocked,
    /// Answered with a challenge instead of the page: the request went no further.
    Challenged,
    /// Passed the challenge, or had passed one before.
    PassedChallenge,
    /// Flagged by a rule that only logs, and let through to the app.
    Logged,
    /// Let through on a rule of the customer's own that skips or allows.
    LetThrough,
    /// Something none of the above names.
    Other,
}

impl EdgeAction {
    /// Node's value, as [`EDGE_ACTION_ATTRIBUTE`] holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Challenged => "challenged",
            Self::PassedChallenge => "passed-challenge",
            Self::Logged => "logged",
            Self::LetThrough => "let-through",
            Self::Other => "other",
        }
    }

    /// Whether the request went no further than the edge: the app never saw it.
    pub fn stopped_at_the_edge(self) -> bool {
        matches!(self, Self::Blocked | Self::Challenged)
    }
}

/// The attribute every imported edge event carries its action under.
pub const EDGE_ACTION_ATTRIBUTE: &str = "oneuptime.edge.action";

/// How many requests the event stands for: an edge that is busy reports one in so many. A count
/// summed of these is an estimate when any is above 1.
pub const EDGE_SAMPLE_INTERVAL_ATTRIBUTE: &str = "oneuptime.edge.sample_interval";

/// A sample interval, as a whole number of requests: 1 for anything unreadable.
pub fn read_edge_sample_interval(value: Option<&JsValue>) -> u64 {
    let number = match value {
        Some(JsValue::Number(number)) => *number,
        Some(value) => js_string_to_number(js_trim(&js_to_string(value))),
        None => return 1,
    };
    if number.fract() == 0.0 && number >= 1.0 {
        number as u64
    } else {
        1
    }
}
