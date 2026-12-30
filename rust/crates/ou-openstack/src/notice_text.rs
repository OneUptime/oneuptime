//! What a project's notice says (Node's `Utils/OpenStack/OpenStackProjectNoticeText.ts`).
//!
//! Written from the facts a notice holds and nothing else: never an incident's title or
//! description, which name hosts and every other project on them. So what one project reads can
//! only be about that project, by construction: nothing else is in the facts to leak.
//!
//! Every word from a cloud goes through `reportedValue`, in the email and in the webhook: a project
//! or region can be called anything, and nothing in a name acts in a mail client, a chat room or
//! whatever reads the webhook.

use crate::blast_radius::{describe_holdings, Holdings, COUNTS};
use crate::js::{is_truthy, iso_of_time};
use crate::waste::fact_time;
use ou_kubernetes::js::to_js_string;
use ou_kubernetes::js_builtins::trim;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_monitor_text::record_text::neutralize_reported_value;
use serde_json::{Map, Value};

/// What a notice is sent as (`OpenStackProjectNoticeMessage`).
#[derive(Debug, Clone, PartialEq)]
pub struct NoticeMessage {
    /// An email's subject, a status page announcement's title.
    pub subject: String,
    /// What it says, in Markdown.
    pub markdown: String,
    /// What a webhook is posted, before its delivery's id is added.
    pub webhook: Value,
}

/// What goes in a subject line: one short line, whatever a name holds (`SUBJECT_NAME_LENGTH`).
const SUBJECT_NAME_LENGTH: usize = 80;

/// The words a notice ends with.
const WHY_YOU_ARE_TOLD: &str = "You are told because whoever runs this cloud set this address to hear about this project. They can change that.";

/// `toOneLine`: no control character, line breaks among them, as a header holds none; at most
/// 80 UTF-16 units before an ellipsis.
fn to_one_line(value: &str) -> String {
    let mut line = String::new();
    let mut units = 0;
    for character in value.chars() {
        if units >= SUBJECT_NAME_LENGTH {
            return format!("{line}...");
        }
        let code = u32::from(character);
        let kept = if code < 32 || code == 127 {
            ' '
        } else {
            character
        };
        units += kept.len_utf16();
        line.push(kept);
    }
    trim(&line).to_string()
}

/// `reported`: a value from a cloud as text and only text (`FeedMarkdown.reportedValue(value || "")`).
fn reported(value: Option<&Value>) -> String {
    match value {
        Some(value) if is_truthy(value) => neutralize_reported_value(&to_js_string(value)),
        _ => String::new(),
    }
}

/// `toUtc`: "2026-12-18 12:00 UTC", or none for no time.
fn to_utc(value: Option<&Value>) -> Option<String> {
    let value = value.filter(|value| is_truthy(value))?;
    let iso = iso_of_time(fact_time(Some(value))?)?;
    Some(format!("{} UTC", iso.get(..16)?.replacen('T', " ", 1)))
}

/// `toLowerStart`: the first UTF-16 unit lowercased, which leaves a first character outside the
/// Basic Multilingual Plane as it is.
fn to_lower_start(words: &str) -> String {
    let mut characters = words.chars();
    match characters.next() {
        Some(first) if first.len_utf16() == 1 => first.to_lowercase().chain(characters).collect(),
        _ => words.to_string(),
    }
}

/// `nameOf`: in a code span, because in a sentence a mail client's Markdown would make a link of
/// a project called https://example.com, and nobody chose to send that.
fn name_of(value: Option<&Value>) -> MarkdownText {
    FeedMarkdown::code(&reported(value))
}

/// `a || b`.
fn either<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    first.filter(|value| is_truthy(value)).or(second)
}

fn text<'a>(facts: &'a Value, name: &str) -> &'a str {
    facts.get(name).and_then(Value::as_str).unwrap_or("")
}

fn truthy<'a>(facts: &'a Value, name: &str) -> Option<&'a Value> {
    facts.get(name).filter(|value| is_truthy(value))
}

/// `whereItIs`.
fn where_it_is(facts: &Value) -> MarkdownText {
    let (zone, region) = (truthy(facts, "zoneName"), truthy(facts, "regionName"));
    let (zone_name, region_name) = (name_of(zone), name_of(region));
    let (zone_name, region_name) = (
        MarkdownArg::from(&zone_name),
        MarkdownArg::from(&region_name),
    );
    match (zone, region) {
        (Some(_), Some(_)) => FeedMarkdown::template(
            &[" in availability zone ", ", region ", ""],
            &[zone_name, region_name],
        ),
        (Some(_), None) => FeedMarkdown::template(&[" in availability zone ", ""], &[zone_name]),
        (None, Some(_)) => FeedMarkdown::template(&[" in region ", ""], &[region_name]),
        (None, None) => FeedMarkdown::template(&[""], &[]),
    }
}

/// `headline`.
fn headline(facts: &Value) -> MarkdownText {
    let place = where_it_is(facts);
    let words = text(facts, "partWords");
    let (literals, words) = match text(facts, "event") {
        "Incident Opened" => (["**", "", " has an incident.**"], words.to_string()),
        "Incident Resolved" => (
            ["**The incident on ", "", " is resolved.**"],
            to_lower_start(words),
        ),
        "Maintenance Planned" => (
            ["**Maintenance is planned on ", "", ".**"],
            to_lower_start(words),
        ),
        _ => (
            ["**The maintenance on ", "", " has ended.**"],
            to_lower_start(words),
        ),
    };
    FeedMarkdown::template(
        &literals,
        &[MarkdownArg::from(&words), MarkdownArg::from(&place)],
    )
}

/// `subjectOf`.
fn subject_of(facts: &Value, name: &str) -> String {
    let part = to_lower_start(text(facts, "partWords"));
    match text(facts, "event") {
        "Incident Opened" => format!("OpenStack notice for {name}: incident on {part}"),
        "Incident Resolved" => format!("OpenStack notice for {name}: incident on {part} resolved"),
        "Maintenance Planned" => {
            format!("OpenStack notice for {name}: maintenance planned on {part}")
        }
        _ => format!("OpenStack notice for {name}: maintenance on {part} ended"),
    }
}

/// A delivery's holdings, as `describeOpenStackBlastRadiusCounts` reads them.
fn holdings_of(facts: &Value) -> Holdings {
    let mut holdings = Holdings::default();
    for (count, key, ..) in COUNTS {
        let amount = facts
            .get("holdings")
            .and_then(|holdings| holdings.get(key))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        holdings.add(count, amount);
    }
    holdings
}

/// A plain sentence of the notice, its values escaped.
fn sentence(literals: &[&str], values: &[&str]) -> MarkdownText {
    let values: Vec<MarkdownArg<'_>> = values
        .iter()
        .map(|value| MarkdownArg::Text(value))
        .collect();
    FeedMarkdown::template(literals, &values)
}

/// `writeOpenStackProjectNotice`: a notice's subject, its words and its webhook's body, from the
/// facts its delivery keeps.
pub fn write_notice(facts: &Value) -> NoticeMessage {
    let project = either(facts.get("projectName"), facts.get("projectId"));
    let name = reported(project);
    let name_in_text = name_of(project);
    let holdings = describe_holdings(&holdings_of(facts));
    let starts_at = to_utc(facts.get("startsAt"));
    let ends_at = to_utc(facts.get("endsAt"));
    let occurred_at = to_utc(facts.get("occurredAt"));
    let event = text(facts, "event");
    let is_over = matches!(event, "Incident Resolved" | "Maintenance Ended");

    let mut sections: Vec<MarkdownText> = vec![headline(facts)];
    let name_arg = MarkdownArg::from(&name_in_text);
    sections.push(if holdings.is_empty() {
        FeedMarkdown::template(&["This is about project ", "."], &[name_arg])
    } else if is_over {
        FeedMarkdown::template(
            &["Project ", " holds ", " there."],
            &[name_arg, MarkdownArg::from(&holdings)],
        )
    } else {
        FeedMarkdown::template(
            &["This affects project ", ": ", "."],
            &[name_arg, MarkdownArg::from(&holdings)],
        )
    });
    match event {
        "Maintenance Planned" => {
            match (&starts_at, &ends_at) {
                (Some(starts), Some(ends)) => {
                    sections.push(sentence(&["Planned from ", " to ", "."], &[starts, ends]));
                }
                (Some(starts), None) => {
                    sections.push(sentence(&["Planned to start at ", "."], &[starts]));
                }
                _ => {}
            }
            sections.push(sentence(
                &["You will be told again when it has ended."],
                &[],
            ));
        }
        "Incident Opened" => {
            if let Some(at) = &occurred_at {
                sections.push(sentence(&["Started at ", "."], &[at]));
            }
            sections.push(sentence(
                &["You will be told again when it is resolved."],
                &[],
            ));
        }
        _ => {
            if let Some(at) = &occurred_at {
                sections.push(sentence(&["Over at ", "."], &[at]));
            }
        }
    }
    sections.push(sentence(&[WHY_YOU_ARE_TOLD], &[]));
    let items: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::from).collect();
    let markdown = FeedMarkdown::join(&items, "\n\n").into_string();

    NoticeMessage {
        subject: subject_of(facts, &to_one_line(&name)),
        webhook: webhook_of(facts, &markdown),
        markdown,
    }
}

/// The webhook's body: what is undefined in the facts is left out, as JSON leaves it out.
fn webhook_of(facts: &Value, markdown: &str) -> Value {
    let reported_or_null = |name: &str| match truthy(facts, name) {
        Some(value) => Value::String(reported(Some(value))),
        None => Value::Null,
    };
    let as_it_is = |object: &mut Map<String, Value>, key: &str, name: &str| {
        if let Some(value) = facts.get(name) {
            object.insert(key.to_string(), value.clone());
        }
    };
    let mut project = Map::new();
    project.insert(
        "id".to_string(),
        Value::String(reported(facts.get("projectId"))),
    );
    project.insert("name".to_string(), reported_or_null("projectName"));
    let mut part = Map::new();
    as_it_is(&mut part, "kind", "partKind");
    as_it_is(&mut part, "description", "partWords");
    part.insert("regionName".to_string(), reported_or_null("regionName"));
    part.insert("availabilityZone".to_string(), reported_or_null("zoneName"));
    let window = if truthy(facts, "startsAt").is_some() || truthy(facts, "endsAt").is_some() {
        let mut window = Map::new();
        for name in ["startsAt", "endsAt"] {
            window.insert(
                name.to_string(),
                truthy(facts, name).cloned().unwrap_or(Value::Null),
            );
        }
        Value::Object(window)
    } else {
        Value::Null
    };
    let mut webhook = Map::new();
    webhook.insert(
        "kind".to_string(),
        Value::String("openstack.project.notice".to_string()),
    );
    as_it_is(&mut webhook, "event", "event");
    as_it_is(&mut webhook, "occurredAt", "occurredAt");
    webhook.insert("project".to_string(), Value::Object(project));
    webhook.insert("part".to_string(), Value::Object(part));
    as_it_is(&mut webhook, "holdings", "holdings");
    webhook.insert("window".to_string(), window);
    webhook.insert("message".to_string(), Value::String(markdown.to_string()));
    Value::Object(webhook)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subject_line_holds_one_short_line() {
        assert_eq!(to_one_line("  a\nb\u{7}  "), "a b");
        let long = "x".repeat(81);
        assert_eq!(to_one_line(&long), format!("{}...", "x".repeat(80)));
        assert_eq!(to_one_line(&"x".repeat(80)), "x".repeat(80));
    }

    #[test]
    fn a_first_character_past_the_basic_plane_is_left_as_it_is() {
        assert_eq!(to_lower_start("An instance"), "an instance");
        assert_eq!(to_lower_start("\u{10400} part"), "\u{10400} part");
        assert_eq!(to_lower_start(""), "");
    }
}
