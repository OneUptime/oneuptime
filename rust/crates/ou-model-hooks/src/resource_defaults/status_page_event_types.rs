//! What a subscriber of a status page can choose to hear of.

use serde_json::Value;

/// The kinds of events a subscriber can choose (`StatusPageEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPageEventType {
    Incident,
    Announcement,
    ScheduledEvent,
}

impl StatusPageEventType {
    const ALL: [Self; 3] = [Self::Incident, Self::Announcement, Self::ScheduledEvent];

    /// The name a subscription lists it by.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Announcement => "Announcement",
            Self::ScheduledEvent => "Scheduled Event",
        }
    }

    /// The one that has this name.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|event_type| event_type.name() == name)
    }
}

/// Refuses `written`, a subscription's list of event types, when it holds anything else than their
/// names: its subscriber would never hear of an event. What the subscription lists already, which
/// is `held`, may stay: the forms send the whole list back with every save.
pub fn check_subscribed_event_types(written: &Value, held: &Value) -> Result<(), String> {
    let may_be_listed = |item: &Value| {
        item.as_str().and_then(StatusPageEventType::named).is_some()
            || held.as_array().is_some_and(|held| held.contains(item))
    };
    let is_taken = match written {
        Value::Null => true,
        Value::Array(items) => items.iter().all(may_be_listed),
        other => other == "" || other == held,
    };
    if is_taken {
        return Ok(());
    }
    let names = StatusPageEventType::ALL.map(StatusPageEventType::name);
    Err(format!(
        "Event types must be a list of any of these: {}.",
        names.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_subscription_lists_event_types_by_the_names_there_are() {
        let nothing = Value::Null;
        for (written, held, is_taken) in [
            (json!(["Incident"]), &nothing, true),
            (
                json!(["Scheduled Event", "Announcement", "Incident"]),
                &nothing,
                true,
            ),
            (json!([]), &nothing, true),
            (Value::Null, &nothing, true),
            (json!(""), &nothing, true),
            // Another name, or one of the three written otherwise.
            (json!(["Incidents"]), &nothing, false),
            (
                json!(["Incident", "Scheduled Maintenance"]),
                &nothing,
                false,
            ),
            (json!(["incident"]), &nothing, false),
            (json!(["Incident "]), &nothing, false),
            (json!([""]), &nothing, false),
            // No text, and no list.
            (json!(["Incident", 5]), &nothing, false),
            (json!([null]), &nothing, false),
            (json!([{ "value": "Incident" }]), &nothing, false),
            (json!("Incident"), &nothing, false),
            (json!({ "Incident": true }), &nothing, false),
            // What the subscription lists already.
            (json!(["Incidents"]), &json!(["Incidents"]), true),
            (json!(["Incident", 5]), &json!([5, "Incidents"]), true),
            (json!("Incident"), &json!("Incident"), true),
            (json!(["Alerts"]), &json!(["Incidents"]), false),
        ] {
            let refusal =
                "Event types must be a list of any of these: Incident, Announcement, Scheduled Event.";
            let answer = if is_taken {
                Ok(())
            } else {
                Err(refusal.to_string())
            };
            assert_eq!(
                check_subscribed_event_types(&written, held),
                answer,
                "{written} where {held} is saved"
            );
        }
    }
}
