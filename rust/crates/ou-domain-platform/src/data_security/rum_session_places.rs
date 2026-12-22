//! Where a RUM application's sessions keep the tags a page gives them, and the other parts of a
//! session a place can be in (Node's `Types/DataSecurity/RumSessionPlaces.ts` and the RUM half of
//! `TelemetryLeakFix.ts` at `9d77202ce4e`).
//!
//! A session's tags are what its page hands the session recorder with `setTags()` and
//! `addTag()`. They are stored as sent in every masking mode, in the session's own tags column,
//! and everyone who can list sessions reads them: a wider audience than the identity ACL over
//! what `identify()` hands it. A finding in one names it `sessions.tags.<key>`.

use super::kinds::kind;

/// `RUM_SESSION_TAGS_PREFIX`.
pub const RUM_SESSION_TAGS_PREFIX: &str = "sessions.tags.";
/// `RUM_SET_TAGS_CALL`: the recorder method that writes session tags (`setTags`).
pub const RUM_SET_TAGS_CALL: &str = "setTags";

/// `isRumSessionTagLocation`: whether a session replay store's place is one of a session's tags.
pub fn is_rum_session_tag_location(location: Option<&str>) -> bool {
    let at = ou_database_agent::js::js_trim(location.unwrap_or_default());
    at.len() > RUM_SESSION_TAGS_PREFIX.len() && at.starts_with(RUM_SESSION_TAGS_PREFIX)
}

/// The part of a session a place is in (`RumSessionPart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RumSessionPart {
    /// One tag's place, or the tags whole (`sessions.tags`).
    Tags,
    /// Its user's details: the label and traits `identify()` gives it.
    User,
    /// The recorder's attributes.
    Attributes,
}

/// `getRumSessionPart`: the part of a session a place is in, read in any case - none for a place
/// that is no session's.
pub fn rum_session_part(location: Option<&str>) -> Option<RumSessionPart> {
    let at = ou_database_agent::js::js_trim(location.unwrap_or_default()).to_lowercase();
    if at == RUM_SESSION_TAGS_PREFIX[..RUM_SESSION_TAGS_PREFIX.len() - 1]
        || at.starts_with(RUM_SESSION_TAGS_PREFIX)
    {
        return Some(RumSessionPart::Tags);
    }
    if at.starts_with("sessions.identifieduser") {
        return Some(RumSessionPart::User);
    }
    at.starts_with("sessions.attributes.")
        .then_some(RumSessionPart::Attributes)
}

/// A telemetry store's kind of record (`TelemetryLeakSignal`), as far as a RUM application's
/// session replays hold three of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RumTelemetryLeakSignal {
    RumLogs,
    RumSpans,
    RumSessions,
}

/// `RUM_SIGNAL_OF_PREFIX`.
const RUM_SIGNAL_OF_PREFIX: &[(&str, RumTelemetryLeakSignal)] = &[
    ("logs.attributes.", RumTelemetryLeakSignal::RumLogs),
    ("spans.attributes.", RumTelemetryLeakSignal::RumSpans),
    ("sessions.", RumTelemetryLeakSignal::RumSessions),
];

/// `getRumTelemetryLeakSignal`: the kind of record a session replay store's place is in - none
/// for another store, or a place of none of them.
pub fn rum_telemetry_leak_signal(
    store_kind: Option<&str>,
    location: Option<&str>,
) -> Option<RumTelemetryLeakSignal> {
    if store_kind != Some(kind::TELEMETRY_SESSION_REPLAYS) {
        return None;
    }
    let at = ou_database_agent::js::js_trim(location.unwrap_or_default());
    RUM_SIGNAL_OF_PREFIX
        .iter()
        .find(|(prefix, _)| at.starts_with(prefix) && at.len() > prefix.len())
        .map(|(_, signal)| *signal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_of_a_session_is_in_one_of_its_parts() {
        assert_eq!(
            rum_session_part(Some("sessions.tags")),
            Some(RumSessionPart::Tags)
        );
        assert_eq!(
            rum_session_part(Some(" Sessions.Tags.customer ")),
            Some(RumSessionPart::Tags)
        );
        assert_eq!(
            rum_session_part(Some("sessions.identifiedUserLabel")),
            Some(RumSessionPart::User)
        );
        assert_eq!(
            rum_session_part(Some("sessions.identifiedUserTraits.email")),
            Some(RumSessionPart::User)
        );
        assert_eq!(
            rum_session_part(Some("sessions.attributes.page")),
            Some(RumSessionPart::Attributes)
        );
        assert_eq!(rum_session_part(Some("logs.attributes.email")), None);
        assert_eq!(rum_session_part(None), None);
        assert!(is_rum_session_tag_location(Some("sessions.tags.build")));
        assert!(!is_rum_session_tag_location(Some("sessions.tags.")));
    }

    #[test]
    fn a_session_replays_place_is_one_kind_of_record() {
        let replays = Some(kind::TELEMETRY_SESSION_REPLAYS);
        assert_eq!(
            rum_telemetry_leak_signal(replays, Some("logs.attributes.email")),
            Some(RumTelemetryLeakSignal::RumLogs)
        );
        assert_eq!(
            rum_telemetry_leak_signal(replays, Some("spans.attributes.user.email")),
            Some(RumTelemetryLeakSignal::RumSpans)
        );
        assert_eq!(
            rum_telemetry_leak_signal(replays, Some("sessions.identifiedUserLabel")),
            Some(RumTelemetryLeakSignal::RumSessions)
        );
        assert_eq!(
            rum_telemetry_leak_signal(replays, Some("logs.attributes.")),
            None
        );
        assert_eq!(
            rum_telemetry_leak_signal(Some(kind::TELEMETRY_LOGS), Some("logs.attributes.email")),
            None
        );
    }
}
