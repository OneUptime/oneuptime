//! The steps that look into the case (`SecurityPlaybookActions.checkThreatIntel` and
//! `lookUpEntityActivity`): its users, hosts and addresses looked up in the project's threat
//! intel and in its security events, as OneUptime itself - every feed and every source of the
//! project.
//!
//! Each says whether it found something, which a later step can wait on, and Check threat intel
//! says whether an entity matched, which a step that runs only then waits on. A step that finds
//! nothing succeeded: it looked.

use super::actions::{said, Outcome, StepContext};
use super::engine::{EVENT_ENTITY_ACTIVITY, EVENT_THREAT_INTEL};
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ParamOptions, QuerySettings, Statement};
use ou_domain_platform::security_data_hooks::common::object;
use ou_domain_platform::security_threat_intel_lookup::{
    best_indicator_by_matched_value, find_active_indicators_by_values, ActiveIndicator,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::security_playbook_steps::{
    ACTIVITY_LOOKBACK_DEFAULT_HOURS, ACTIVITY_LOOKBACK_HOURS,
};
use serde_json::{json, Value};
use uuid::Uuid;

/// The most entities a step that acts on them reads in one run (`PLAYBOOK_STEP_ENTITY_LIMIT`).
pub const PLAYBOOK_STEP_ENTITY_LIMIT: usize = 10;
/// The most values one activity lookup reads (`OBSERVABLE_ACTIVITY_MAX_VALUES`).
pub const OBSERVABLE_ACTIVITY_MAX_VALUES: usize = 50;
/// The most matches a Check threat intel step names in its line.
const MATCHES_NAMED: usize = 10;
/// How long an activity lookup may run (`getQuerySettings({ maxExecutionTimeInSeconds: 30 })`).
const ACTIVITY_LOOKUP_SECONDS: u32 = 30;
/// A case with nothing to look up says so.
const NO_ENTITIES: &str = "The case has no entities to look up.";

/// "entity" or "entities".
fn entities_word(count: usize) -> &'static str {
    if count == 1 {
        "entity"
    } else {
        "entities"
    }
}

/// `word`, or `word` and an s.
fn plural(count: u64, word: &str) -> String {
    if count == 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

/// A severity's OCSF name by its id (`ocsfSeverityFromId`).
pub fn ocsf_severity_name(id: i64) -> &'static str {
    match id {
        1 => "Informational",
        2 => "Low",
        3 => "Medium",
        4 => "High",
        5 => "Critical",
        6 => "Fatal",
        99 => "Other",
        _ => "Unknown",
    }
}

/// A time as the server writes it (`OneUptimeDate.getDateAsFormattedString`): in English, on
/// the server's clock - UTC, 24 hours - with its zone, "Nov 5, 2025, 05:14 UTC".
pub fn formatted_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %H:%M UTC").to_string()
}

/// How the security events named one value over a window (`ObservableActivity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservableActivity {
    /// The value, as the events wrote it.
    pub value: String,
    /// How many events named it.
    pub event_count: u64,
    /// How many of them were findings.
    pub finding_count: u64,
    /// The worst severity among them, by its OCSF id.
    pub max_severity_id: i64,
    /// When the latest was.
    pub last_seen: Option<DateTime<Utc>>,
}

/// A whole number of a row ClickHouse returned: a 64-bit one is written as text.
fn count_of(row: &Value, key: &str) -> u64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_u64().unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// A time ClickHouse returned ("2026-10-14 09:00:00.000000000", in UTC); none for none.
fn time_of(row: &Value, key: &str) -> Option<DateTime<Utc>> {
    let text = row.get(key)?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .map(|at| at.and_utc())
        .filter(|at| at.timestamp() > 0)
}

/// One line of a match: the value, the range it is in when that is how it matched, and the
/// indicator, its feed and how sure the feed is.
fn match_line(indicator: &ActiveIndicator) -> MarkdownText {
    let matched = indicator.matched_value();
    let value = FeedMarkdown::code(matched);
    let range = if matched == indicator.indicator_value {
        MarkdownText::default()
    } else {
        let range = FeedMarkdown::code(&indicator.indicator_value);
        FeedMarkdown::template(&[" (in ", ")"], &[MarkdownArg::Markdown(&range)])
    };
    let name = [
        indicator.indicator_name.as_str(),
        indicator.indicator_type.as_str(),
    ]
    .into_iter()
    .find(|name| !name.is_empty())
    .unwrap_or("indicator");
    let confidence = indicator.confidence.to_string();
    FeedMarkdown::template(
        &["", "", ": ", ", feed **", "**, confidence ", ""],
        &[
            MarkdownArg::Markdown(&value),
            MarkdownArg::Markdown(&range),
            MarkdownArg::Text(name),
            MarkdownArg::Text(&indicator.feed_name),
            MarkdownArg::Text(&confidence),
        ],
    )
}

impl StepContext<'_> {
    /// Looks the case's entities up in the project's threat intel, and raises the case's priority
    /// to the step's when one is known-bad and the case is below it (`checkThreatIntel`).
    pub(super) async fn check_threat_intel(&self) -> Result<Outcome, String> {
        let entities = &self.case.entities;
        if entities.is_empty() {
            return Ok(Outcome::skipped(said(&[NO_ENTITIES], &[])));
        }
        let ch = self.deps.clickhouse.as_ref().ok_or(
            "Threat intel could not be read: this OneUptime server has no ClickHouse to read it from.",
        )?;
        let values: Vec<String> = entities
            .iter()
            .map(|entity| entity.value.trim().to_lowercase())
            .collect();
        let indicators = find_active_indicators_by_values(
            ch,
            &self.case.project_id.to_string(),
            &values,
            Utc::now(),
        )
        .await?;
        let looked_up = entities.len().to_string();
        if indicators.is_empty() {
            let mut outcome = Outcome::succeeded(said(
                &["Looked up ", " ", " in threat intel: none is known-bad."],
                &[&looked_up, entities_word(entities.len())],
            ))
            .about(EVENT_THREAT_INTEL);
            outcome.found = Some(false);
            return Ok(outcome);
        }
        // The most confident indicator for each value: an address's, or a range's that holds it.
        let matches = best_indicator_by_matched_value(&indicators);
        let mut priority_note = MarkdownText::default();
        let raise_to = Uuid::try_parse(self.step.text("raisePriorityToId")).ok();
        if raise_to.is_some() {
            let values = self.values().await?;
            // Raised only: a case already at it, or above it, stays where it is.
            if let Some(priority) = values.priority(raise_to) {
                if !values.is_at_least(self.case.priority_id, Some(priority.id)) {
                    self.update_case(object([("securityCasePriorityId", json!(priority.id))]))
                        .await?;
                    priority_note = said(&[" Raised the priority to **", "**."], &[&priority.name]);
                }
            }
        }
        let named: Vec<MarkdownText> = matches
            .iter()
            .take(MATCHES_NAMED)
            .map(|indicator| FeedMarkdown::code(indicator.matched_value()))
            .collect();
        let named: Vec<MarkdownArg<'_>> = named.iter().map(MarkdownArg::Markdown).collect();
        let named = FeedMarkdown::join(&named, ", ");
        let count = matches.len().to_string();
        let are = if matches.len() == 1 {
            "entity is"
        } else {
            "entities are"
        };
        let summary = FeedMarkdown::template(
            &["", " ", " known-bad in threat intel: ", ".", ""],
            &[
                MarkdownArg::Text(&count),
                MarkdownArg::Text(are),
                MarkdownArg::Markdown(&named),
                MarkdownArg::Markdown(&priority_note),
            ],
        );
        let lines: Vec<MarkdownText> = matches.iter().map(match_line).collect();
        let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        let mut outcome = Outcome::succeeded(summary).about(EVENT_THREAT_INTEL);
        outcome.threat_intel_matched = true;
        outcome.found = Some(true);
        outcome.details = Some(FeedMarkdown::bullet_list(&lines, None));
        Ok(outcome)
    }

    /// How the project's security events named each of `values` from `start` to `end`, the
    /// busiest first, at most 50 (`SecurityEventService.findObservableActivity`): every source of
    /// the project, as OneUptime's own read.
    async fn observable_activity(
        &self,
        values: &[String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ObservableActivity>, String> {
        let mut wanted: Vec<String> = Vec::new();
        for value in values {
            let value = value.trim();
            if !value.is_empty() && !wanted.iter().any(|known| known == value) {
                wanted.push(value.to_string());
            }
        }
        wanted.truncate(OBSERVABLE_ACTIVITY_MAX_VALUES);
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let ch = self.deps.clickhouse.as_ref().ok_or(
            "Security events could not be read: this OneUptime server has no ClickHouse to read them from.",
        )?;
        let mut statement = Statement::from_sql(
            "SELECT observable AS value, count() AS eventCount, \
             countIf(classUid IN (2004, 2005)) AS findingCount, max(severityId) AS maxSeverityId, \
             min(time) AS firstSeen, max(time) AS lastSeen FROM ",
        );
        statement.push_identifier(ch.database());
        statement.push_sql(
            ".SecurityEventItemV1 ARRAY JOIN observables AS observable WHERE projectId = ",
        );
        statement.push_param(ChParamType::String, self.case.project_id.to_string());
        statement.push_sql(" AND time >= ");
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
        statement.push_sql(" AND time <= ");
        statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
        // A case's people and addresses: no record ClickHouse keeps of the query may hold them.
        statement.push_sql(" AND hasAny(observables, ");
        statement.push_text_array_param(&wanted, ParamOptions::read_by_index());
        statement.push_sql(") AND has(");
        statement.push_text_array_param(&wanted, ParamOptions::keep_out_of_plan());
        statement.push_sql(&format!(
            ", observable) GROUP BY value ORDER BY eventCount DESC LIMIT {OBSERVABLE_ACTIVITY_MAX_VALUES}"
        ));
        let settings = QuerySettings {
            max_execution_time_secs: Some(ACTIVITY_LOOKUP_SECONDS),
            ..QuerySettings::default()
        };
        let rows = ch
            .query_statement_json_values(&statement, &settings)
            .await
            .map_err(|error| format!("Security events could not be read: {error}"))?;
        Ok(rows
            .iter()
            .map(|row| ObservableActivity {
                value: row
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                event_count: count_of(row, "eventCount"),
                finding_count: count_of(row, "findingCount"),
                max_severity_id: i64::try_from(count_of(row, "maxSeverityId")).unwrap_or(0),
                last_seen: time_of(row, "lastSeen"),
            })
            .collect())
    }

    /// Looks up what the project's security events said of the case's entities over the step's
    /// hours (`lookUpEntityActivity`): at most 20 of them.
    pub(super) async fn look_up_entity_activity(&self) -> Result<Outcome, String> {
        let entities: Vec<&str> = self
            .case
            .entities
            .iter()
            .take(PLAYBOOK_STEP_ENTITY_LIMIT * 2)
            .map(|entity| entity.value.as_str())
            .collect();
        if entities.is_empty() {
            return Ok(Outcome::skipped(said(&[NO_ENTITIES], &[])));
        }
        let hours = match self.step.config.get("lookbackInHours") {
            Some(Value::Number(hours)) => hours.as_i64(),
            Some(Value::String(hours)) => hours.trim().parse().ok(),
            _ => None,
        }
        .filter(|hours| ACTIVITY_LOOKBACK_HOURS.contains(hours))
        .unwrap_or(ACTIVITY_LOOKBACK_DEFAULT_HOURS);
        let end = Utc::now();
        let start = end - Duration::hours(hours);
        let values: Vec<String> = entities.iter().map(|value| (*value).to_string()).collect();
        let activity = self.observable_activity(&values, start, end).await?;
        let rows: Vec<MarkdownText> = activity
            .iter()
            .map(|item| {
                let value = FeedMarkdown::code(&item.value);
                let events = item.event_count.to_string();
                let findings = item.finding_count.to_string();
                let last_seen = item
                    .last_seen
                    .map_or_else(|| "never".to_string(), formatted_date);
                FeedMarkdown::template(
                    &["", ": ", " ", ", ", " ", ", worst ", ", last seen ", ""],
                    &[
                        MarkdownArg::Markdown(&value),
                        MarkdownArg::Text(&events),
                        MarkdownArg::Text(&plural(item.event_count, "event")),
                        MarkdownArg::Text(&findings),
                        MarkdownArg::Text(&plural(item.finding_count, "finding")),
                        MarkdownArg::Text(ocsf_severity_name(item.max_severity_id)),
                        MarkdownArg::Text(&last_seen),
                    ],
                )
            })
            .collect();
        let quiet = entities.len().saturating_sub(activity.len());
        let quiet_note = if quiet > 0 {
            said(&[", ", " had none"], &[&quiet.to_string()])
        } else {
            MarkdownText::default()
        };
        let looked_up = entities.len().to_string();
        let hours_text = hours.to_string();
        let active = activity.len().to_string();
        let summary = FeedMarkdown::template(
            &[
                "Looked up ",
                " ",
                " over the last ",
                " ",
                ": ",
                " had events",
                ".",
            ],
            &[
                MarkdownArg::Text(&looked_up),
                MarkdownArg::Text(entities_word(entities.len())),
                MarkdownArg::Text(&hours_text),
                MarkdownArg::Text(&plural(u64::try_from(hours).unwrap_or(0), "hour")),
                MarkdownArg::Text(&active),
                MarkdownArg::Markdown(&quiet_note),
            ],
        );
        let mut outcome = Outcome::succeeded(summary).about(EVENT_ENTITY_ACTIVITY);
        outcome.found = Some(!activity.is_empty());
        if !rows.is_empty() {
            let rows: Vec<MarkdownArg<'_>> = rows.iter().map(MarkdownArg::Markdown).collect();
            outcome.details = Some(FeedMarkdown::bullet_list(&rows, None));
        }
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_severity_is_named_as_ocsf_names_it() {
        assert_eq!(ocsf_severity_name(4), "High");
        assert_eq!(ocsf_severity_name(99), "Other");
        assert_eq!(ocsf_severity_name(42), "Unknown");
    }

    #[test]
    fn a_clickhouse_time_is_read_in_utc() {
        let row = json!({ "lastSeen": "2026-10-14 09:05:00.000000000", "never": "1970-01-01 00:00:00.000000000", "empty": "  ", "n": 7, "s": "12" });
        assert_eq!(
            time_of(&row, "lastSeen").map(formatted_date).as_deref(),
            Some("Oct 14, 2026, 09:05 UTC")
        );
        assert_eq!(time_of(&row, "never"), None);
        assert_eq!(time_of(&row, "empty"), None);
        assert_eq!(time_of(&row, "missing"), None);
        assert_eq!(count_of(&row, "n"), 7);
        assert_eq!(count_of(&row, "s"), 12);
        assert_eq!(count_of(&row, "missing"), 0);

        let ind = ActiveIndicator {
            indicator_value: "198.51.100.0/24".to_string(),
            matched_value: Some("198.51.100.5".to_string()),
            indicator_name: String::new(),
            indicator_type: String::new(),
            feed_name: "AbuseCH".to_string(),
            feed_id: String::new(),
            stix_id: String::new(),
            confidence: 90.0,
        };
        let line = match_line(&ind);
        assert!(line.as_str().contains("198.51.100.0/24"));
        assert!(line.as_str().contains("indicator"));
    }
}
