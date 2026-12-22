//! Which rule of ingest reaches a telemetry finding's place (Node's
//! `Types/DataSecurity/TelemetryScrubTarget.ts` at `9d77202ce4e`).
//!
//! A finding in telemetry names a data type and a location: body, attributes.user.email,
//! events.login.token, message, a prompt's key, a metric's attribute or name. Ingest hides data
//! before it is stored with rules of three kinds: log scrub rules (logs, a RUM application's logs,
//! and its sessions' tags), trace scrub rules (spans, exceptions - each a copy of its span's
//! exception event - and AI calls), and metric pipeline rules, which redact a metric attribute's
//! value by its key. This says which kind reaches a location, and which part of the record the
//! location is - or none: a session's other details are written by session replay ingest, which
//! runs no rule over them, and a metric's name is set where the code creates the metric.

use super::kinds::kind;
use super::rum_session_places::RUM_SESSION_TAGS_PREFIX;

/// The rules a place is reached by (`ScrubRuleSignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubRuleSignal {
    Log,
    Trace,
    Metric,
}

impl ScrubRuleSignal {
    /// As Node writes it: "log", "trace", "metric".
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Trace => "trace",
            Self::Metric => "metric",
        }
    }
}

/// Where in a record a finding sits, as scrub rules name the parts (`ScrubbedField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubbedField {
    Body,
    Attributes,
    Events,
    Name,
}

impl ScrubbedField {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Body => "body",
            Self::Attributes => "attributes",
            Self::Events => "events",
            Self::Name => "name",
        }
    }
}

/// The rules that reach a finding, and the part of the record it sits in (`ScrubTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubTarget {
    pub signal: ScrubRuleSignal,
    pub field: ScrubbedField,
    /// For a value under a key, the key a sensitive-keys rule reads, or a metric pipeline rule
    /// redacts. For an event's attribute, the last part of the location.
    pub key: Option<String>,
}

pub const ATTRIBUTES_PREFIX: &str = "attributes.";
pub const EVENTS_PREFIX: &str = "events.";
pub const RUM_LOGS_PREFIX: &str = "logs.attributes.";
pub const RUM_SPANS_PREFIX: &str = "spans.attributes.";
pub const RUM_SESSIONS_PREFIX: &str = "sessions.";
/// A metric's own name, as a finding names it.
pub const METRIC_NAME_LOCATION: &str = "name";

fn key_after<'a>(location: &'a str, prefix: &str) -> Option<&'a str> {
    location.strip_prefix(prefix).filter(|key| !key.is_empty())
}

fn event_target(location: &str) -> Option<ScrubTarget> {
    let rest = key_after(location, EVENTS_PREFIX)?;
    let key = rest
        .rfind('.')
        .filter(|dot| *dot > 0 && *dot < rest.len() - 1)
        .map(|dot| rest[dot + 1..].to_string());
    Some(ScrubTarget {
        signal: ScrubRuleSignal::Trace,
        field: ScrubbedField::Events,
        key,
    })
}

fn attribute_target(
    location: &str,
    prefix: &str,
    signal: ScrubRuleSignal,
    field: ScrubbedField,
) -> Option<ScrubTarget> {
    key_after(location, prefix).map(|key| ScrubTarget {
        signal,
        field,
        key: Some(key.to_string()),
    })
}

fn whole(signal: ScrubRuleSignal, field: ScrubbedField) -> Option<ScrubTarget> {
    Some(ScrubTarget {
        signal,
        field,
        key: None,
    })
}

/// `getScrubTarget`: which rules reach a location of a telemetry store, and which part of the
/// record it is - or none when no rule does.
pub fn scrub_target(store_kind: Option<&str>, location: &str) -> Option<ScrubTarget> {
    use ScrubRuleSignal::{Log, Metric, Trace};
    use ScrubbedField::{Attributes, Body, Events, Name};
    match store_kind? {
        kind::TELEMETRY_LOGS if location == "body" => whole(Log, Body),
        kind::TELEMETRY_LOGS => attribute_target(location, ATTRIBUTES_PREFIX, Log, Attributes),
        kind::TELEMETRY_TRACES if location == "name" => whole(Trace, Name),
        kind::TELEMETRY_TRACES => attribute_target(location, ATTRIBUTES_PREFIX, Trace, Attributes)
            .or_else(|| event_target(location)),
        // An exception is its span's exception event: the events' rules scrub it.
        kind::TELEMETRY_EXCEPTIONS if location == "message" || location == "stackTrace" => {
            whole(Trace, Events)
        }
        kind::TELEMETRY_EXCEPTIONS => attribute_target(location, ATTRIBUTES_PREFIX, Trace, Events),
        kind::TELEMETRY_AI_CONVERSATIONS if location.starts_with(EVENTS_PREFIX) => {
            event_target(location)
        }
        // A prompt or answer, named for the span attribute it is in.
        kind::TELEMETRY_AI_CONVERSATIONS => {
            attribute_target(location, ATTRIBUTES_PREFIX, Trace, Attributes).or_else(|| {
                (!location.is_empty()).then(|| ScrubTarget {
                    signal: Trace,
                    field: Attributes,
                    key: Some(location.to_string()),
                })
            })
        }
        // A session's tags: its log rules, as a log's attributes.
        kind::TELEMETRY_SESSION_REPLAYS => {
            attribute_target(location, RUM_LOGS_PREFIX, Log, Attributes)
                .or_else(|| attribute_target(location, RUM_SPANS_PREFIX, Trace, Attributes))
                .or_else(|| attribute_target(location, RUM_SESSION_TAGS_PREFIX, Log, Attributes))
        }
        // A data point's or its resource's attribute: redacted by its key.
        kind::TELEMETRY_METRICS => {
            attribute_target(location, ATTRIBUTES_PREFIX, Metric, Attributes)
        }
        _ => None,
    }
}

/// `isMetricNameFinding`: whether a finding sits in a metric's name.
pub fn is_metric_name_finding(store_kind: Option<&str>, location: Option<&str>) -> bool {
    store_kind == Some(kind::TELEMETRY_METRICS)
        && ou_database_agent::js::js_trim(location.unwrap_or_default()) == METRIC_NAME_LOCATION
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(
        store_kind: &str,
        location: &str,
    ) -> Option<(ScrubRuleSignal, ScrubbedField, Option<String>)> {
        scrub_target(Some(store_kind), location)
            .map(|target| (target.signal, target.field, target.key))
    }

    #[test]
    fn each_place_is_reached_by_its_signals_rules() {
        use ScrubRuleSignal::{Log, Metric, Trace};
        use ScrubbedField::{Attributes, Body, Events, Name};
        let key = |key: &str| Some(key.to_string());
        assert_eq!(
            target(kind::TELEMETRY_LOGS, "body"),
            Some((Log, Body, None))
        );
        assert_eq!(
            target(kind::TELEMETRY_LOGS, "attributes.user.email"),
            Some((Log, Attributes, key("user.email")))
        );
        assert_eq!(target(kind::TELEMETRY_LOGS, "attributes."), None);
        assert_eq!(
            target(kind::TELEMETRY_TRACES, "name"),
            Some((Trace, Name, None))
        );
        assert_eq!(
            target(kind::TELEMETRY_TRACES, "events.login.token"),
            Some((Trace, Events, key("token")))
        );
        assert_eq!(
            target(kind::TELEMETRY_TRACES, "events.login"),
            Some((Trace, Events, None))
        );
        assert_eq!(
            target(kind::TELEMETRY_EXCEPTIONS, "message"),
            Some((Trace, Events, None))
        );
        assert_eq!(
            target(kind::TELEMETRY_EXCEPTIONS, "attributes.email"),
            Some((Trace, Events, key("email")))
        );
        assert_eq!(
            target(kind::TELEMETRY_AI_CONVERSATIONS, "gen_ai.prompt"),
            Some((Trace, Attributes, key("gen_ai.prompt")))
        );
        assert_eq!(
            target(kind::TELEMETRY_SESSION_REPLAYS, "sessions.tags.customer"),
            Some((Log, Attributes, key("customer")))
        );
        assert_eq!(
            target(
                kind::TELEMETRY_SESSION_REPLAYS,
                "spans.attributes.user.email"
            ),
            Some((Trace, Attributes, key("user.email")))
        );
        assert_eq!(
            target(
                kind::TELEMETRY_SESSION_REPLAYS,
                "sessions.identifiedUserLabel"
            ),
            None
        );
        assert_eq!(
            target(kind::TELEMETRY_METRICS, "attributes.user"),
            Some((Metric, Attributes, key("user")))
        );
        assert_eq!(target(kind::TELEMETRY_METRICS, "name"), None);
        assert_eq!(scrub_target(None, "body"), None);
        assert!(is_metric_name_finding(
            Some(kind::TELEMETRY_METRICS),
            Some(" name ")
        ));
        assert!(!is_metric_name_finding(
            Some(kind::TELEMETRY_LOGS),
            Some("name")
        ));
    }
}
