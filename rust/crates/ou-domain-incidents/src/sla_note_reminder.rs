//! The notes an SLA rule posts on an incident while it stays open, worded as Node's
//! `IncidentSla:SendNoteReminders` words them: the rule's template, or Node's own when the
//! rule has none, with its `{{placeholders}}` filled (`processTemplate`).

use crate::node_dates::server_date;
use chrono::{DateTime, Utc};
use ou_config::{TextRoom, MAX_FILLED_MB};
use std::borrow::Cow;

/// The internal note Node posts when the rule gives no template of its own.
pub const DEFAULT_INTERNAL_NOTE_TEMPLATE: &str = "**SLA Reminder**: This incident has been open for {{elapsedTime}}.\n\n- Response Deadline: {{responseDeadline}}\n- Resolution Deadline: {{resolutionDeadline}}\n- Current Status: {{slaStatus}}\n\nPlease provide an update on the incident progress.";

/// The public note Node posts when the rule gives no template of its own.
pub const DEFAULT_PUBLIC_NOTE_TEMPLATE: &str = "**Status Update**: Our team continues to work on resolving this incident.\n\n- Current Status: {{slaStatus}}\n- Time Open: {{elapsedTime}}\n\nWe appreciate your patience and will provide another update soon.";

/// What a note's placeholders are filled from.
#[derive(Debug, Clone, Default)]
pub struct NoteFacts {
    /// The incident's title, as typed.
    pub incident_title: String,
    /// What `{{incidentNumber}}` reads.
    pub incident_number: String,
    /// The SLA's status ("On Track", "Response Breached", ...).
    pub sla_status: String,
    /// When the SLA started.
    pub sla_started_at: Option<DateTime<Utc>>,
    /// The SLA's response deadline.
    pub response_deadline: Option<DateTime<Utc>>,
    /// The SLA's resolution deadline.
    pub resolution_deadline: Option<DateTime<Utc>>,
    /// When the incident was acknowledged.
    pub responded_at: Option<DateTime<Utc>>,
}

/// The template a note is written from: the rule's, or `default` when the rule's is empty.
pub fn template_or<'a>(rule_template: Option<&'a str>, default: &'a str) -> &'a str {
    rule_template
        .filter(|text| !text.is_empty())
        .unwrap_or(default)
}

/// What `{{incidentNumber}}` reads: the number with its prefix when there is one and it is
/// asked for (the internal note's read selects it, the public note's does not), else the
/// number, else nothing.
pub fn incident_number_text(number: Option<i32>, with_prefix: Option<&str>) -> String {
    with_prefix
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .or_else(|| number.map(|n| n.to_string()))
        .unwrap_or_default()
}

/// The whole minutes between two moments, either way round (Node's
/// `OneUptimeDate.getDifferenceInMinutes`).
fn minutes_between(a: DateTime<Utc>, b: DateTime<Utc>) -> i64 {
    (a - b).num_minutes().abs()
}

/// A duration as Node's job writes it: "45 minutes", "2 hours 5 minutes", "3 days 4 hours".
pub fn format_duration(minutes: i64) -> String {
    if minutes < 60 {
        return format!("{minutes} minutes");
    }
    let hours = minutes / 60;
    let remaining_minutes = minutes % 60;
    if hours < 24 {
        if remaining_minutes > 0 {
            return format!("{hours} hours {remaining_minutes} minutes");
        }
        return format!("{hours} hours");
    }
    let days = hours / 24;
    let remaining_hours = hours % 24;
    if remaining_hours > 0 {
        return format!("{days} days {remaining_hours} hours");
    }
    format!("{days} days")
}

/// The time left until a `deadline`, and from then on how long it has been missed: until `now`, or
/// until what it asks for was `done`. "N/A" where there is none, or where it was met. Node gave the
/// time since a missed deadline as if it were left.
fn time_left(
    deadline: Option<DateTime<Utc>>,
    done: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> String {
    let Some(deadline) = deadline else {
        return "N/A".to_owned();
    };
    if now < deadline {
        return format_duration(minutes_between(deadline, now));
    }
    // In whole seconds, as the SLA's status is worked out.
    if done.is_some_and(|done| done.timestamp() <= deadline.timestamp()) {
        return "N/A".to_owned();
    }
    let missed_by = minutes_between(done.unwrap_or(now), deadline);
    format!("Overdue by {}", format_duration(missed_by))
}

/// `template` with its placeholders filled at `now`, in the order Node fills them. The title
/// is escaped as Markdown wants a value a person typed (`FeedMarkdown.templateText`): the
/// note is posted without anyone reading it first, a public one on the status page too.
pub fn fill_template(template: &str, facts: &NoteFacts, now: DateTime<Utc>) -> String {
    let elapsed_minutes = facts
        .sla_started_at
        .map_or(0, |started| minutes_between(now, started));
    let written =
        |deadline: Option<DateTime<Utc>>| deadline.map_or_else(|| "N/A".to_owned(), server_date);
    let title = ou_markdown::escape::escape_markdown_value(&facts.incident_title, false);
    let elapsed = format_duration(elapsed_minutes);
    let response_deadline = written(facts.response_deadline);
    let resolution_deadline = written(facts.resolution_deadline);
    let time_to_response = time_left(facts.response_deadline, facts.responded_at, now);
    // Notes are posted only while the incident is open.
    let time_to_resolution = time_left(facts.resolution_deadline, None, now);
    let room = TextRoom::of_megabytes(MAX_FILLED_MB);
    ou_i18n::fill_placeholders(template, |key| match key {
        "incidentTitle" => {
            let has_room = room.take(title.len()).is_ok();
            has_room.then_some(Cow::Borrowed(title.as_str()))
        }
        "incidentNumber" => Some(Cow::Borrowed(facts.incident_number.as_str())),
        "elapsedTime" => Some(Cow::Borrowed(elapsed.as_str())),
        "responseDeadline" => Some(Cow::Borrowed(response_deadline.as_str())),
        "resolutionDeadline" => Some(Cow::Borrowed(resolution_deadline.as_str())),
        "slaStatus" => Some(Cow::Borrowed(facts.sla_status.as_str())),
        "timeToResponseDeadline" => Some(Cow::Borrowed(time_to_response.as_str())),
        "timeToResolutionDeadline" => Some(Cow::Borrowed(time_to_resolution.as_str())),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    #[test]
    fn durations_are_written_as_node_writes_them() {
        assert_eq!(format_duration(0), "0 minutes");
        assert_eq!(format_duration(1), "1 minutes");
        assert_eq!(format_duration(59), "59 minutes");
        assert_eq!(format_duration(60), "1 hours");
        assert_eq!(format_duration(125), "2 hours 5 minutes");
        assert_eq!(format_duration(24 * 60), "1 days");
        assert_eq!(format_duration(3 * 24 * 60 + 4 * 60 + 59), "3 days 4 hours");
    }

    #[test]
    fn a_deadline_says_the_time_left_and_then_how_long_it_is_missed() {
        let now = Utc::now();
        let at = |minutes: i64| Some(now + Duration::minutes(minutes));
        for (deadline, done, says) in [
            (None, None, "N/A"),
            (at(125), None, "2 hours 5 minutes"),
            (at(0), None, "Overdue by 0 minutes"),
            (at(-120), None, "Overdue by 2 hours"),
            // Acknowledged in time, before the deadline and after it, and too late.
            (at(30), at(-10), "30 minutes"),
            (at(-120), at(-130), "N/A"),
            (at(-120), at(-120), "N/A"),
            (at(-120), at(-110), "Overdue by 10 minutes"),
        ] {
            assert_eq!(
                time_left(deadline, done, now),
                says,
                "{deadline:?} {done:?}"
            );
        }
    }

    #[test]
    fn a_template_is_filled_as_node_fills_it() {
        let Some(now) = Utc.with_ymd_and_hms(2026, 3, 2, 10, 0, 0).single() else {
            return;
        };
        let facts = NoteFacts {
            incident_title: "Checkout ![down](http://x)".to_owned(),
            incident_number: "INC-7".to_owned(),
            sla_status: "Response Breached".to_owned(),
            sla_started_at: Some(now - Duration::minutes(130)),
            response_deadline: Some(now - Duration::minutes(10)),
            ..NoteFacts::default()
        };
        assert_eq!(
            fill_template(DEFAULT_INTERNAL_NOTE_TEMPLATE, &facts, now),
            "**SLA Reminder**: This incident has been open for 2 hours 10 minutes.\n\n- Response Deadline: Mar 2, 2026, 09:50 UTC\n- Resolution Deadline: N/A\n- Current Status: Response Breached\n\nPlease provide an update on the incident progress."
        );
        assert_eq!(
            fill_template(DEFAULT_PUBLIC_NOTE_TEMPLATE, &facts, now),
            "**Status Update**: Our team continues to work on resolving this incident.\n\n- Current Status: Response Breached\n- Time Open: 2 hours 10 minutes\n\nWe appreciate your patience and will provide another update soon."
        );
        let filled = fill_template(
            "{{incidentNumber}} {{incidentTitle}}: {{timeToResponseDeadline}} / {{timeToResolutionDeadline}}",
            &facts,
            now,
        );
        assert!(filled.starts_with("INC-7 Checkout "), "{filled}");
        assert!(
            !filled.contains("![down]"),
            "the title is no image: {filled}"
        );
        assert!(
            filled.ends_with(": Overdue by 10 minutes / N/A"),
            "{filled}"
        );

        // Single-pass fill: a placeholder literal inside the incident title is never expanded.
        let tricky = NoteFacts {
            incident_title: "Saw {{incidentNumber}} fail".to_owned(),
            ..facts
        };
        let rendered = fill_template("{{incidentTitle}} ({{incidentNumber}})", &tricky, now);
        assert_eq!(rendered, "Saw {{incidentNumber}} fail (INC-7)");
    }

    #[test]
    fn what_a_note_takes_of_the_title_has_a_limit() {
        let facts = NoteFacts {
            incident_title: "x".repeat(1024 * 1024),
            ..NoteFacts::default()
        };
        let filled = |times: usize| {
            let note = fill_template(&"{{incidentTitle}}".repeat(times), &facts, Utc::now());
            (
                note.len() / facts.incident_title.len(),
                note.ends_with("x{{incidentTitle}}"),
            )
        };
        assert_eq!(filled(16), (16, false));
        assert_eq!(filled(17), (16, true));
    }

    #[test]
    fn a_rule_without_a_template_gets_nodes_and_a_number_its_prefix() {
        assert_eq!(template_or(None, "default"), "default");
        assert_eq!(template_or(Some(""), "default"), "default");
        assert_eq!(template_or(Some(" "), "default"), " ");
        assert_eq!(template_or(Some("mine"), "default"), "mine");
        assert_eq!(incident_number_text(Some(7), Some("INC-7")), "INC-7");
        assert_eq!(incident_number_text(Some(7), Some("")), "7");
        assert_eq!(incident_number_text(Some(7), None), "7");
        assert_eq!(incident_number_text(None, None), "");
    }
}
