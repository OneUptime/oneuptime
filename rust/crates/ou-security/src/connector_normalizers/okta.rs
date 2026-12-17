//! An Okta System Log event (a `LogEvent` of `GET /api/v1/logs`) as an OCSF identity event
//! (`OktaNormalizer.ts`).
//!
//! The System Log is one stream of very different things - sign-ins, MFA challenges, account
//! edits, group membership, policy evaluations, API tokens - so the OCSF class is chosen from
//! the prefix of `eventType`, which Okta itself sorts its events by. What has no OCSF class keeps
//! class 0 under a name made of its event type: nothing is dropped for not mapping.

use super::{event_of, first_said, DETECTION_FINDING};
use crate::log_parsers::helpers::{
    build_observables, content_hash_event_uid, parse_event_time, payload_attributes,
    prettify_event_type, read_string, read_value, source_time_or_now,
};
use crate::log_parsers::js::{is_js_whitespace, js_lower, js_trim};
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// Who makes the record.
pub const VENDOR_NAME: &str = "Okta";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Okta System Log";

const AUTHENTICATION: (i32, &str) = (3002, "Authentication");
const ACCOUNT_CHANGE: (i32, &str) = (3001, "Account Change");
const GROUP_MANAGEMENT: (i32, &str) = (3006, "Group Management");

/// What Okta writes for a target with no identifier of its own: no observable.
const PLACEHOLDER_IDENTIFIER: &str = "unknown";

/// What kind of event an event type is (`OktaEventClassification`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OktaEventClass {
    /// The OCSF class, by id.
    pub class_uid: i32,
    /// Its name; for class 0, the event type's own words.
    pub class_name: String,
    /// The OCSF activity.
    pub activity_name: String,
    /// The rule that found it, for one of Okta's own detections.
    pub rule_name: String,
}

struct Target {
    kind: String,
    alternate_id: String,
    display_name: String,
}

impl Target {
    /// What the target is known by: its alternate id, else its name.
    fn identifier(&self) -> String {
        if !self.alternate_id.is_empty() && !is_placeholder(&self.alternate_id) {
            self.alternate_id.clone()
        } else {
            self.display_name.clone()
        }
    }
}

fn is_placeholder(identifier: &str) -> bool {
    js_lower(identifier) == PLACEHOLDER_IDENTIFIER
}

/// The words of `text`, what separates them (white space, dots and dashes) read as `_`.
fn event_type_words(text: &str) -> String {
    let mut words = String::new();
    let mut in_separator = false;

    for character in text.chars() {
        if is_js_whitespace(character) || matches!(character, '.' | '-') {
            if !in_separator {
                words.push('_');
            }

            in_separator = true;
        } else {
            words.push(character);
            in_separator = false;
        }
    }

    prettify_event_type(&words)
}

/// `user.account.update_password` as `Update Password`.
fn last_segment_words(event_type: &str) -> String {
    let last = event_type
        .split('.')
        .rfind(|segment| !segment.is_empty())
        .unwrap_or("");

    event_type_words(last)
}

/// Whether a record is a System Log event: it has an event type, and its own id or the time it
/// was published. Okta's error envelope has none of them.
pub fn is_recognized(raw: &JsObject) -> bool {
    !read_string(raw, "eventType").is_empty()
        && (!read_string(raw, "uuid").is_empty() || !read_string(raw, "published").is_empty())
}

/// Which OCSF class an event type is of, by its prefix
/// (<https://developer.okta.com/docs/reference/api/event-types/>).
pub fn classify(event_type: &str, outcome_result: &str) -> OktaEventClass {
    let kind = js_trim(event_type);
    let lower = js_lower(kind);
    let class = |(uid, name): (i32, &str), activity: String, rule: &str| OktaEventClass {
        class_uid: uid,
        class_name: name.to_owned(),
        activity_name: activity,
        rule_name: rule.to_owned(),
    };
    let signed_in = |activity: &str| class(AUTHENTICATION, activity.to_owned(), "");

    if lower == "user.session.start" {
        return signed_in("Logon");
    }

    if lower == "user.session.end" {
        return signed_in("Logoff");
    }

    if lower.starts_with("user.mfa.") {
        return signed_in("Authentication Ticket");
    }

    if lower.starts_with("user.authentication.") {
        return signed_in("Logon");
    }

    // The rest of a session's events (opening the admin app, impersonation) are about a session
    // that is signed in, and are neither a logon nor a logoff.
    if lower.starts_with("user.session.") {
        return signed_in("Other");
    }

    if lower.starts_with("user.account.") || lower.starts_with("user.lifecycle.") {
        return class(ACCOUNT_CHANGE, last_segment_words(kind), "");
    }

    if lower.starts_with("group.") {
        return class(GROUP_MANAGEMENT, last_segment_words(kind), "");
    }

    // Okta's own detections (threat insight, suspicious activity reports), and a sign-on policy
    // that denied access, which is a rule firing on the actor: findings, named by their type.
    let is_denied_sign_on =
        lower == "policy.evaluate_sign_on" && outcome_result.to_uppercase() == "DENY";

    if lower.starts_with("security.") || is_denied_sign_on {
        return class(DETECTION_FINDING, "Create".to_owned(), kind);
    }

    OktaEventClass {
        class_uid: 0,
        class_name: first_said([event_type_words(kind), "Okta event".to_owned()]),
        activity_name: last_segment_words(kind),
        rule_name: String::new(),
    }
}

/// An event's severity. Okta's WARN and ERROR are graded above syslog's: it keeps WARN for
/// suspicious activity and failed policies, ERROR for failures of its own. A sign-in that was
/// refused is Low, not Informational: it is what every password-spray detection counts.
fn severity_of(severity_text: &str, class_uid: i32, outcome_result: &str) -> OcsfSeverity {
    let severity = match js_trim(severity_text).to_uppercase().as_str() {
        "DEBUG" | "INFO" => OcsfSeverity::Informational,
        "WARN" => OcsfSeverity::Medium,
        "ERROR" => OcsfSeverity::High,
        _ => OcsfSeverity::from_text(severity_text).unwrap_or(OcsfSeverity::Unknown),
    };
    let was_refused = matches!(outcome_result.to_uppercase().as_str(), "FAILURE" | "DENY");

    if class_uid == AUTHENTICATION.0 && severity == OcsfSeverity::Informational && was_refused {
        return OcsfSeverity::Low;
    }

    severity
}

/// An outcome (`LogOutcome`) in the words events use; one Okta adds later, as its own words.
fn status_of(outcome_result: &str) -> String {
    let outcome = js_trim(outcome_result).to_uppercase();
    let known = match outcome.as_str() {
        "SUCCESS" => "Success",
        "FAILURE" => "Failure",
        "SKIPPED" => "Skipped",
        "ALLOW" => "Allowed",
        "DENY" => "Denied",
        "CHALLENGE" => "Challenge",
        "UNKNOWN" => "Unknown",
        "RATE_LIMIT" => "Rate Limited",
        "DEFERRED" => "Deferred",
        "SCHEDULED" => "Scheduled",
        "ABANDONED" => "Abandoned",
        "UNANSWERED" => "Unanswered",
        _ => return prettify_event_type(&outcome),
    };

    known.to_owned()
}

fn targets_of(raw: &JsObject) -> Vec<Target> {
    let Some(JsValue::Array(items)) = read_value(raw, "target") else {
        return Vec::new();
    };

    items
        .iter()
        .filter_map(JsValue::as_object)
        .map(|target| Target {
            kind: js_lower(&read_string(target, "type")),
            alternate_id: read_string(target, "alternateId"),
            display_name: read_string(target, "displayName"),
        })
        .collect()
}

/// A System Log event as a security event.
pub fn normalize(raw: &JsObject) -> NormalizedEvent {
    let event_type = read_string(raw, "eventType");
    let outcome_result = read_string(raw, "outcome.result");
    let outcome_reason = read_string(raw, "outcome.reason");
    let class = classify(&event_type, &outcome_result);
    let severity = severity_of(
        &read_string(raw, "severity"),
        class.class_uid,
        &outcome_result,
    );
    // Okta stamps `published` when it writes the event: both what a poll goes by and the event's
    // time. `uuid` is the event's own id.
    let (time, stored_time_range) =
        source_time_or_now(parse_event_time(read_value(raw, "published")), false);
    let actor = read_string(raw, "actor.alternateId");
    let client_ip = read_string(raw, "client.ipAddress");
    let targets = targets_of(raw);
    let identifier_of = |kinds: &[&str]| {
        targets
            .iter()
            .find(|target| kinds.contains(&target.kind.as_str()))
            .map(Target::identifier)
            .unwrap_or_default()
    };
    let said_why = if outcome_reason.is_empty() {
        event_type.clone()
    } else {
        format!("{event_type}: {outcome_reason}")
    };
    let mut observables = vec![actor.clone()];
    observables.extend(
        targets
            .iter()
            .map(|target| target.alternate_id.clone())
            .filter(|id| !is_placeholder(id)),
    );
    observables.push(client_ip.clone());

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match read_string(raw, "uuid") {
            uuid if uuid.is_empty() => content_hash_event_uid(raw),
            uuid => uuid,
        },
        activity_name: class.activity_name,
        status_name: status_of(&outcome_result),
        message: first_said([
            read_string(raw, "displayMessage"),
            said_why,
            "Okta System Log event".to_owned(),
        ]),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        rule_name: class.rule_name,
        principal_user: first_said([actor, read_string(raw, "actor.displayName")]),
        principal_ip: client_ip,
        target_user: identifier_of(&["user"]),
        target_resource: identifier_of(&["appinstance", "application"]),
        observables: build_observables(&observables),
        attributes: payload_attributes(raw),
        ..event_of((class.class_uid, &class.class_name), severity)
    }
}
