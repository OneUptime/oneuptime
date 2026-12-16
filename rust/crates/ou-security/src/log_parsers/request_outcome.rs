//! How far a request got, as its status says (`SecurityEventRequestOutcome.ts`,
//! `RequestOutcome.ts`).

use super::js::{js_number_to_string, js_string_to_number, js_trim};

/// How far a request got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityEventRequestOutcome {
    /// Turned away before a handler did anything (4xx).
    Rejected,
    /// A handler ran and answered (2xx, 3xx).
    ReachedApp,
    /// The request broke something (5xx).
    Errored,
    /// The request reached the database.
    ReachedDatabase,
}

impl SecurityEventRequestOutcome {
    /// Node's value, as `NormalizedEvent::request_outcome` holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            SecurityEventRequestOutcome::Rejected => "Rejected",
            SecurityEventRequestOutcome::ReachedApp => "Reached App",
            SecurityEventRequestOutcome::Errored => "Errored",
            SecurityEventRequestOutcome::ReachedDatabase => "Reached Database",
        }
    }

    /// The outcome a value names.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Rejected" => Some(SecurityEventRequestOutcome::Rejected),
            "Reached App" => Some(SecurityEventRequestOutcome::ReachedApp),
            "Errored" => Some(SecurityEventRequestOutcome::Errored),
            "Reached Database" => Some(SecurityEventRequestOutcome::ReachedDatabase),
            _ => None,
        }
    }
}

/// `requestOutcomeFromStatusCode`.
pub fn request_outcome_from_status_code(status_code: i32) -> Option<SecurityEventRequestOutcome> {
    match status_code {
        500..=599 => Some(SecurityEventRequestOutcome::Errored),
        400..=499 => Some(SecurityEventRequestOutcome::Rejected),
        200..=399 => Some(SecurityEventRequestOutcome::ReachedApp),
        _ => None,
    }
}

/// `readStatusCode`: a three-character status 100-599, else 0.
pub fn read_status_code(value: &str) -> i32 {
    let text = js_trim(value);

    if super::js::js_len(text) != 3 {
        return 0;
    }

    let status = js_string_to_number(text);

    if status.fract() == 0.0 && (100.0..=599.0).contains(&status) {
        status as i32
    } else {
        0
    }
}

/// `readStatusCode` of a number.
pub fn read_status_code_number(value: f64) -> i32 {
    read_status_code(&js_number_to_string(value))
}
