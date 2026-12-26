//! What a Security Events monitor counts: the events its step asks for, counted as a search on
//! the Events page counts them (`MonitorStepSecurityEventsMonitorUtil.toQuery`), so a watchlist
//! it reads holds what it holds there. The events of **Send a test attack** are the test's alone,
//! and do not count.
//!
//! An event counts from when it was stored, as detection rules and hunts read events (#17729): a
//! connection imports what a product found every few minutes, so most of it happened before the
//! last minute by then.

use super::attribute_filters::{attribute_clauses, attributes_of};
use super::TelemetryMonitorEvaluator;
use crate::criteria::NotJudged;
use crate::evaluator::EvaluationError;
use crate::infra_scoping::{
    extract_lookback_seconds_with_default, string_list, DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
};
use crate::json::items;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_analytics_api::reads::{count_rows_as, CountAsError};
use ou_db_pg::InteractionProps;
use ou_security::sigma::watchlists::is_watchlist_name;
use ou_telemetry::security_event_rows::{
    MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES, SETUP_TEST_PRODUCT_NAME,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const SECURITY_EVENTS: &str = "SecurityEventItemV1";

/// The fields of an event that can be on a watchlist (`SECURITY_WATCHLIST_FILTER_FIELDS`).
const WATCHLIST_FIELDS: [&str; 8] = [
    "principalUser",
    "principalHost",
    "principalIp",
    "targetUser",
    "targetHost",
    "targetIp",
    "processName",
    "observables",
];

/// The events a step asks for that were stored after `start` and up to `end`, as the query of a
/// search names them. One that happened more than a day before is history somebody imports, and
/// does not count.
fn events_asked_for(
    asked: &Map<String, Value>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Map<String, Value> {
    // The table is sorted by when events happened, which this leaves out nothing of.
    let ahead = ChronoDuration::minutes(MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES + 1);
    let (earliest, latest) = (start - ChronoDuration::days(1), end + ahead);
    let happened = json!({ "_type": "InBetween", "startValue": earliest, "endValue": latest });
    let arrived = json!({ "arrivedAfter": start, "arrivedUntil": end });
    let no_test = json!({ "_type": "NotEqual", "value": SETUP_TEST_PRODUCT_NAME });
    let mut query = Map::from_iter([
        ("time".to_string(), happened),
        ("securityEventArrival".to_string(), arrived),
        ("productName".to_string(), no_test),
    ]);
    for (column, key) in [
        ("primaryEntityId", "telemetryServiceIds"),
        ("severityName", "severityNames"),
        ("className", "classNames"),
    ] {
        let chosen = string_list(asked.get(key));
        if !chosen.is_empty() {
            let any_of = json!({ "_type": "Includes", "value": chosen });
            query.insert(column.to_string(), any_of);
        }
    }
    if let Some(attributes) = asked.get("attributes").filter(|value| value.is_object()) {
        query.insert("attributes".to_string(), attributes.clone());
    }
    let text = asked.get("messageContains").and_then(Value::as_str);
    if let Some(text) = text.filter(|text| !text.is_empty()) {
        let holds = json!({ "_type": "Search", "value": text });
        query.insert("message".to_string(), holds);
    }
    for (field, on_lists) in watchlists_asked_for(asked) {
        query.insert(field.to_string(), Value::Array(on_lists));
    }
    query
}

/// Which lists each field has to be on, or not on, for an event to count: all of them. A row of
/// the form that nobody finished names no list or no field, and asks for nothing.
pub(super) fn watchlists_asked_for(asked: &Map<String, Value>) -> Vec<(&'static str, Vec<Value>)> {
    let rows: Vec<(&str, Value)> = items(asked.get("watchlistFilters"))
        .iter()
        .filter_map(|row| {
            let text = |key: &str| row.get(key).and_then(Value::as_str).map(str::trim);
            let name = text("watchlist").filter(|name| is_watchlist_name(name))?;
            let is_not_on_list = row.get("isNotOnList") == Some(&Value::Bool(true));
            let operator = if is_not_on_list {
                "NotOnWatchlist"
            } else {
                "OnWatchlist"
            };
            Some((text("field")?, json!({ "_type": operator, "value": name })))
        })
        .collect();
    let of_field = |field: &'static str| {
        let on_lists: Vec<Value> = rows
            .iter()
            .filter(|(of, _)| *of == field)
            .map(|(_, on_list)| on_list.clone())
            .collect();
        (!on_lists.is_empty()).then_some((field, on_lists))
    };
    WATCHLIST_FIELDS.into_iter().filter_map(of_field).collect()
}

impl TelemetryMonitorEvaluator {
    /// Counts the events of a step's window. A list the project does not have, or one that cannot
    /// be read, leaves the monitor as it is: taken for an empty one, "is not on the list" would
    /// hold for every event, and what is on it would alert nobody.
    pub(super) async fn query_security_events(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let asked = step.get("securityEventsMonitor").and_then(Value::as_object);
        let seconds = extract_lookback_seconds_with_default(
            asked,
            "lastXSecondsOfEvents",
            None,
            DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(seconds);
        // A search takes an operator that does not exist for a text.
        attribute_clauses(asked.and_then(attributes_of))?;
        let query = asked.map_or_else(
            || events_asked_for(&Map::new(), start, now),
            |asked| events_asked_for(asked, start, now),
        );
        let in_project = InteractionProps {
            tenant_id: Some(project_id.to_string()),
            ..InteractionProps::root()
        };
        let (pool, clickhouse) = (&self.pool, &self.clickhouse);
        let count = count_rows_as(clickhouse, pool, &in_project, SECURITY_EVENTS, query, true)
            .await
            .map_err(|error| match error {
                CountAsError::MissingWatchlists(names) => {
                    let names = names.join(", ");
                    NotJudged(format!("The project has no watchlist named {names}.")).into()
                }
                CountAsError::Read(error) => EvaluationError::Telemetry(error.to_string()),
            })?;
        Ok(json!({ "securityEventCount": count, "evaluatedAt": now.to_rfc3339() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn asked(step: Value) -> Result<Value, Box<dyn std::error::Error>> {
        let end = DateTime::from_timestamp(1_781_524_800, 0).ok_or("no time")?;
        let step = step.as_object().cloned().unwrap_or_default();
        let mut query = events_asked_for(&step, end - ChronoDuration::minutes(5), end);
        for window in ["time", "securityEventArrival"] {
            query.remove(window).ok_or(window)?;
        }
        assert_eq!(
            query.remove("productName"),
            Some(json!({ "_type": "NotEqual", "value": "OneUptime setup test" }))
        );
        Ok(Value::Object(query))
    }

    #[test]
    fn a_step_asks_for_its_events_as_a_search_does() -> TestResult {
        let nothing = json!({
            "telemetryServiceIds": [], "severityNames": [], "classNames": [],
            "messageContains": "", "watchlistFilters": [],
        });
        assert_eq!(asked(nothing)?, json!({}));
        let step = json!({
            "telemetryServiceIds": [{ "_type": "ObjectID", "value": "0b7a4b1e-1f1c-4c53-9f51-0a3f1b2c3d4e" }],
            "severityNames": ["High", "Critical"], "classNames": ["Authentication"],
            "messageContains": "sign in ", "attributes": { "country": "NL", "attempts": 3 },
        });
        assert_eq!(
            asked(step)?,
            json!({
                "primaryEntityId": {
                    "_type": "Includes", "value": ["0b7a4b1e-1f1c-4c53-9f51-0a3f1b2c3d4e"],
                },
                "severityName": { "_type": "Includes", "value": ["High", "Critical"] },
                "className": { "_type": "Includes", "value": ["Authentication"] },
                "message": { "_type": "Search", "value": "sign in " },
                "attributes": { "country": "NL", "attempts": 3 },
            })
        );
        Ok(())
    }

    #[test]
    fn a_field_is_compared_with_every_list_it_names() -> TestResult {
        let row = |field: &str, watchlist: &str, is_not_on_list: Value| json!({ "field": field, "watchlist": watchlist, "isNotOnList": is_not_on_list });
        let step = json!({ "watchlistFilters": [
            row("principalUser", " vip_users ", json!(false)),
            row("principalUser", "robots", json!(true)),
            row("observables", "bad_addresses", Value::Null),
            // Rows that nobody finished, and what no form writes.
            row("principalIp", "", json!(true)),
            row("", "vip_users", json!(false)),
            row("message", "vip_users", json!(false)),
            row("targetUser", "vip_users", json!("true")),
            "vip_users",
        ] });
        let on = |name: &str| json!({ "_type": "OnWatchlist", "value": name });
        let not_on = |name: &str| json!({ "_type": "NotOnWatchlist", "value": name });
        assert_eq!(
            asked(step)?,
            json!({
                "principalUser": [on("vip_users"), not_on("robots")],
                "observables": [on("bad_addresses")],
                "targetUser": [on("vip_users")],
            })
        );
        Ok(())
    }
}
