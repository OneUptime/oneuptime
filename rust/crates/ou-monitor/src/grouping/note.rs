//! What the monitor's log says of how a criteria that groups took a request
//! (`IncomingRequestIncidentGrouping.describeNote`).

use crate::evaluation_summary::{MonitorEvaluationEvent, MonitorEvaluationEventType};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// How a criteria that groups took a request (`MonitorEvaluationGroupingOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GroupingOutcome {
    /// The request has no value: the criteria took it once for the whole monitor.
    NoValue,
    /// The criteria was met because requests stopped arriving.
    NoRequest,
    /// Every value of the request reported recovered.
    ValuesRecovered,
    /// The request has no value, and reported recovered.
    NoValueRecovered,
    /// The background check read a request again whose values were handled when it arrived.
    ReRead,
    /// Values of the request opened their own, and other items of it have none.
    SomeWithoutValue,
}

/// What the Dashboard words such a note from, in the reader's language
/// (`MonitorEvaluationGroupingNote`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupingNote {
    pub outcome: GroupingOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criteria_name: Option<String>,
    /// The path that the criteria groups by, as the project wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// How many items of the request have no value there and opened nothing of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items_without_value: Option<usize>,
}

impl GroupingNote {
    pub(crate) fn into_event(self, criteria_id: &str, at: DateTime<Utc>) -> MonitorEvaluationEvent {
        let (title, message) = self.in_english();
        MonitorEvaluationEvent {
            related_criteria_id: Some(criteria_id.to_string()),
            grouping: Some(self),
            ..MonitorEvaluationEvent::new(MonitorEvaluationEventType::Grouping, title, message, at)
        }
    }

    /// The title and the message for whoever reads the log without the Dashboard.
    fn in_english(&self) -> (&'static str, String) {
        let name = self.criteria_name.as_deref().unwrap_or("Unnamed criteria");
        let path = self.path.as_deref().unwrap_or_default();
        let without_value = match self.items_without_value {
            Some(1) => format!(
                "1 item in this request has no value at {path}, so it opened nothing of its own."
            ),
            items => format!(
                "{} items in this request have no value at {path}, so they opened nothing of their own.",
                items.unwrap_or_default()
            ),
        };
        match self.outcome {
            GroupingOutcome::NoValue => (
                "No value to group by",
                format!("This request has no value at {path}, so criteria \"{name}\" handled it without grouping, once for the whole monitor."),
            ),
            GroupingOutcome::NoRequest => (
                "No request to group by",
                format!("Criteria \"{name}\" matched because requests stopped arriving, so it handled this without grouping, once for the whole monitor."),
            ),
            GroupingOutcome::ValuesRecovered => {
                let mut message = format!("Every value at {path} in this request reported recovered, so criteria \"{name}\" opened nothing new.");
                if self.items_without_value.is_some() {
                    message = format!("{message} {without_value}");
                }
                ("Nothing new to open", message)
            }
            GroupingOutcome::NoValueRecovered => (
                "Nothing new to open",
                format!("This request has no value at {path} and reported recovered, so criteria \"{name}\" opened nothing new."),
            ),
            GroupingOutcome::ReRead => (
                "Nothing new to open",
                format!("The background check re-read the last request. Criteria \"{name}\" opens one per value only when a request arrives."),
            ),
            GroupingOutcome::SomeWithoutValue => {
                ("Not every item has a value to group by", without_value)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::GroupingNote;
    use crate::grouping::decide_for_matched_criteria;
    use chrono::Utc;
    use serde_json::{json, Map, Value};
    use std::error::Error;

    /// What Node's log says of these requests (`IncomingRequestIncidentGrouping`), one for each
    /// way a criteria can take one. An item that is 0 has a value here (issue #19260).
    const NODE: &str = include_str!("../../tests/fixtures/node_request_groupings.json");

    #[test]
    fn the_log_says_how_a_criteria_took_a_request_as_node_says_it() -> Result<(), Box<dyn Error>> {
        let node: Value = serde_json::from_str(NODE)?;
        let notes = node["notes"].as_array().ok_or("the notes")?;
        assert_eq!(notes.len(), 16);
        for expected in notes {
            let place = expected["grouping"].as_u64().ok_or("a setting")?;
            let grouping = &node["groupings"][usize::try_from(place)?]["grouping"];
            let mut criteria = Map::from_iter([
                ("id".to_string(), json!("criteria")),
                ("incidentGrouping".to_string(), grouping.clone()),
            ]);
            if let Some(name) = expected.get("criteriaName") {
                criteria.insert("name".to_string(), name.clone());
            }
            let request = &node["requests"][expected["request"].as_str().ok_or("a request")?];
            let is_silent = expected["matchedOnSilence"] == true;
            let taken = decide_for_matched_criteria(request, &criteria, is_silent);
            let note: GroupingNote = taken.note.ok_or_else(|| expected.to_string())?;
            let event = serde_json::to_value(note.into_event("criteria", Utc::now()))?;
            assert_eq!(event["type"], "grouping");
            assert_eq!(event["relatedCriteriaId"], "criteria");
            for (field, value) in [
                ("title", &expected["title"]),
                ("message", &expected["message"]),
                ("grouping", &expected["details"]),
            ] {
                assert_eq!(&event[field], value, "{expected}");
            }
        }
        Ok(())
    }
}
