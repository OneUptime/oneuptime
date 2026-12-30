//! The email that stands for the many notifications one person got at once
//! (`EmailRollupRenderer.ts`). Everything about one incident, monitor and so on is one line of it,
//! in the words of the newest, under the heading of its kind.

use chrono::{DateTime, Utc};
use ou_config::js;
use ou_markdown::escape::safe_html_escape;
use ou_notifications::email_color::color_pair;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::rollup_category::{
    rollup_category_label, rollup_category_rank, OTHER, ROLLUP_CATEGORY_ORDER,
};
use serde_json::{json, Map, Value};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};

/// The most lines, the newest ones. How many more there are is said below them.
pub(super) const MOST_LINES: usize = 100;
const LONGEST_PROJECT_NAME: usize = 60;
const LONGEST_TITLE_IN_SUBJECT: usize = 80;
/// The subject names so many kinds, and counts the others.
const KINDS_IN_SUBJECT: usize = 3;

/// A notification that waited for the email.
#[derive(Debug, Clone, Default)]
pub(super) struct RollupItem {
    pub(super) event_type: String,
    pub(super) category: String,
    pub(super) subject: String,
    /// Where the incident, the monitor and so on is in the dashboard.
    pub(super) link: Option<String>,
    pub(super) severity: Option<String>,
    pub(super) severity_color: Option<String>,
    pub(super) state: Option<String>,
    pub(super) state_color: Option<String>,
    pub(super) created_at: DateTime<Utc>,
}

/// Where the email leads: the project, and the page with the switch that turns it off.
pub(super) struct RollupLinks {
    pub(super) project: String,
    pub(super) preferences: String,
}

/// What the notifications about one thing come down to.
struct Line<'a> {
    latest: &'a RollupItem,
    updates: usize,
}

/// `items`, those of one incident, monitor and so on together, the newest first. What has no link
/// is told apart by its words.
fn lines_of(items: &[RollupItem]) -> Vec<Line<'_>> {
    let mut lines: Vec<Line<'_>> = Vec::new();
    let mut places: HashMap<(&str, &str), usize> = HashMap::new();
    for item in items {
        let about = match item.link.as_deref().unwrap_or_default() {
            "" => (item.event_type.as_str(), item.subject.as_str()),
            link => (link, ""),
        };
        match places.entry(about) {
            Entry::Vacant(place) => {
                place.insert(lines.len());
                lines.push(Line {
                    latest: item,
                    updates: 1,
                });
            }
            Entry::Occupied(place) => {
                let line = &mut lines[*place.get()];
                line.updates += 1;
                if item.created_at >= line.latest.created_at {
                    line.latest = item;
                }
            }
        }
    }
    lines.sort_by_key(|line| std::cmp::Reverse(line.latest.created_at));
    lines
}

/// The kind `item` is listed under: "Other" for one that this version does not know.
fn category(item: &RollupItem) -> &str {
    let is_known = ROLLUP_CATEGORY_ORDER.contains(&item.category.as_str());
    if is_known {
        &item.category
    } else {
        OTHER
    }
}

/// How many notifications there are of each kind, most first: `(23, "Incidents")`.
fn counts(items: &[RollupItem]) -> Vec<(usize, &'static str)> {
    let mut by_label: BTreeMap<&'static str, usize> = BTreeMap::new();
    for item in items {
        *by_label
            .entry(rollup_category_label(category(item)))
            .or_default() += 1;
    }
    let mut counts: Vec<_> = by_label
        .into_iter()
        .map(|(label, count)| (count, label))
        .collect();
    counts.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
    counts
}

/// The email about `items`, the oldest first, to somebody in `project_name`.
pub(super) fn rollup_email(
    project_name: &str,
    links: &RollupLinks,
    items: &[RollupItem],
) -> EmailEnvelope {
    let project = match project_name {
        "" => "your project",
        name => name,
    };
    let project = shortened(&without_braces(project), LONGEST_PROJECT_NAME);
    let lines = lines_of(items);
    let (shown, hidden) = lines.split_at(lines.len().min(MOST_LINES));
    let count = items.len();
    let notifications = many(count, "notification", "notifications");
    let counts = counts(items);
    let counted: Vec<String> = counts
        .iter()
        .map(|(count, label)| format!("{count} {label}"))
        .collect();

    let times = items.iter().map(|item| item.created_at);
    let period = times.clone().min().zip(times.max());
    let is_dated = period.is_some_and(|(first, last)| first.date_naive() != last.date_naive());
    let window = period.map(|(first, last)| (at(first, is_dated), at(last, is_dated)));
    let window = match window {
        Some((first, last)) if first != last => format!("{first} to {last}"),
        Some((first, _)) => first,
        None => String::new(),
    };

    let grouped = if count == 1 {
        format!("OneUptime grouped this notification from {project} into a single email. Nothing was suppressed.")
    } else {
        format!("OneUptime grouped these {count} notifications from {project} into a single email instead of sending {count} separate messages. Nothing was suppressed.")
    };
    let vars = json!({
        "rollupTitle": format!("{notifications} from {project}"),
        "rollupIntroHtml": safe_html_escape(&grouped),
        "summaryCount": notifications,
        "summaryWindow": window,
        "categoryCounts": counted.join(" · "),
        "rows": rows(shown, is_dated),
        "hasMore": flag(!hidden.is_empty()),
        "moreTextHtml": safe_html_escape(&not_listed(shown.len(), hidden)),
        "projectHomeLink": links.project,
        "preferencesHtml": safe_html_escape("OneUptime groups owner notifications into a single email when several arrive at once for the same project. To go back to one email per notification, sent the moment it happens, turn off email rollup for this project in your email preferences. The same page can also switch off routine emails in bulk, and it links on to the per-event settings:"),
        "preferencesLink": links.preferences,
    });

    let about = match lines.as_slice() {
        [line] if count == 1 => {
            let title = without_braces(&line.latest.subject);
            shortened(&title, LONGEST_TITLE_IN_SUBJECT)
        }
        _ => {
            let named = &counted[..counted.len().min(KINDS_IN_SUBJECT)];
            match counted.len() - named.len() {
                0 => named.join(", "),
                more => format!("{} +{more} more", named.join(", ")),
            }
        }
    };
    EmailEnvelope {
        subject: format!("[{project}] {notifications}: {about}"),
        is_subject_literal: true,
        template_type: Some("NotificationRollup.hbs".to_owned()),
        vars: match vars {
            Value::Object(vars) => vars,
            _ => Map::new(),
        },
        body: None,
        language: None,
    }
}

/// The lines as `NotificationRollup.hbs` lists them: by kind, the most urgent kind first, each
/// kind with how many notifications its lines stand for.
fn rows(lines: &[Line<'_>], is_dated: bool) -> Vec<Value> {
    let mut kinds: BTreeMap<usize, Vec<&Line<'_>>> = BTreeMap::new();
    for line in lines {
        let rank = rollup_category_rank(category(line.latest));
        kinds.entry(rank).or_default().push(line);
    }
    let mut rows = Vec::with_capacity(lines.len());
    for lines in kinds.values() {
        let updates = lines.iter().map(|line| line.updates).sum();
        for (place, line) in lines.iter().enumerate() {
            let item = line.latest;
            let at = at(item.created_at, is_dated);
            let link = item.link.as_deref().unwrap_or_default();
            let mut row = json!({
                "isSectionStart": flag(place == 0),
                "sectionLabel": rollup_category_label(category(item)),
                "sectionCount": many(updates, "update", "updates"),
                "rowBackground": if place % 2 == 1 { "#f7f9fc" } else { "#ffffff" },
                "title": item.subject,
                "link": link,
                "hasLink": flag(!link.is_empty()),
                "metaLabel": match line.updates {
                    1 => at,
                    updates => format!("{updates} updates · latest {at}"),
                },
            });
            let details = [
                ("severity", "Severity", &item.severity, &item.severity_color),
                (
                    "currentState",
                    "CurrentState",
                    &item.state,
                    &item.state_color,
                ),
            ];
            let mut has_details = false;
            for (name, flag_name, words, color) in details {
                let words = words.as_deref().filter(|words| !words.trim().is_empty());
                let colors = words.and(color.as_deref()).and_then(color_pair);
                has_details |= words.is_some();
                row[name] = json!(words.unwrap_or_default());
                row[format!("has{flag_name}")] = json!(flag(words.is_some()));
                row[format!("has{flag_name}Color")] = json!(flag(colors.is_some()));
                let (color, text_color) = colors
                    .map_or_else(Default::default, |colors| (colors.color, colors.text_color));
                row[format!("{name}Color")] = json!(color);
                row[format!("{name}TextColor")] = json!(text_color);
            }
            row["hasDetails"] = json!(flag(has_details));
            rows.push(row);
        }
    }
    rows
}

/// What is said below the lines when there are more.
fn not_listed(shown: usize, hidden: &[Line<'_>]) -> String {
    if hidden.is_empty() {
        return String::new();
    }
    let updates = many(hidden.len(), "more update", "more updates");
    let covered = hidden.iter().map(|line| line.updates).sum();
    let covered = many(covered, "notification", "notifications");
    let are = if hidden.len() == 1 { "is" } else { "are" };
    format!("Showing the {shown} most recent. {updates} (covering {covered}) {are} not listed here. Open the project to see everything.")
}

/// "14:05 UTC", or "Sep 3, 14:05 UTC" in an email about more than one day.
fn at(time: DateTime<Utc>, is_dated: bool) -> String {
    let format = if is_dated {
        "%b %-d, %H:%M UTC"
    } else {
        "%H:%M UTC"
    };
    time.format(format).to_string()
}

/// "1 update", "2 updates".
fn many(count: usize, one: &str, more: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { more })
}

/// The template compares with these words.
const fn flag(is_so: bool) -> &'static str {
    if is_so {
        "true"
    } else {
        "false"
    }
}

/// A project or a title that looks like a placeholder is not taken for one in a subject.
fn without_braces(text: &str) -> String {
    text.replace("{{", "").replace("}}", "")
}

/// `text`, or as much of it as `most` characters hold with the "…" that says there is more.
fn shortened(text: &str, most: usize) -> String {
    if js::utf16_len(text) <= most {
        text.to_owned()
    } else {
        format!("{}…", js::utf16_prefix(text, most - 1))
    }
}
