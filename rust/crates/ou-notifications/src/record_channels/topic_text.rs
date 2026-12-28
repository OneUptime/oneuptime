//! What the topic of a record's channel says: its severity, its state, who leads it and its title -
//! "Critical · Acknowledged · Incident Commander: Ana Lee · Checkout is down" (Node's
//! `WorkspaceChannelTopicText`, with how Slack, Mattermost and Matrix take a topic).
//!
//! A topic too long for the workspace keeps its status whole and shortens the title. Text a person
//! typed acts as nothing in it: Slack's `&`, `<` and `>` are escaped, and Mattermost's Markdown
//! and mentions.

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{utf16_len, FeedMarkdown, MarkdownArg};

use crate::mattermost_text::neutralize_mentions;

/// Between the parts: no workspace reads a middle dot as markup.
const SEPARATOR: &str = " · ";

/// Where a part was cut short.
const ELLIPSIS: &str = "…";

/// What a record's topic is made from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TopicFacts {
    pub(crate) severity: String,
    pub(crate) state: String,
    /// An incident's primary role, and who holds it.
    pub(crate) lead: Option<(String, String)>,
    pub(crate) title: String,
}

/// The longest topic a workspace takes; none for one whose channels show none OneUptime can keep
/// (Microsoft Teams).
pub(crate) fn max_length(workspace: WorkspaceType) -> Option<usize> {
    match workspace {
        WorkspaceType::Slack | WorkspaceType::Matrix => Some(250),
        WorkspaceType::Mattermost => Some(1024),
        WorkspaceType::MicrosoftTeams => None,
    }
}

/// Text on one line: line breaks and runs of spaces become one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A line as the workspace stores it.
fn escape(workspace: WorkspaceType, line: &str) -> String {
    match workspace {
        WorkspaceType::Slack => line
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"),
        WorkspaceType::Mattermost => neutralize_mentions(
            FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(line)]).as_str(),
        ),
        WorkspaceType::MicrosoftTeams | WorkspaceType::Matrix => line.to_string(),
    }
}

/// A topic as it reads, on one line: two that read the same are the same topic.
pub(crate) fn normalize(workspace: WorkspaceType, topic: &str) -> String {
    if workspace == WorkspaceType::Slack {
        return one_line(
            &topic
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&"),
        );
    }
    one_line(topic)
}

/// The longest start of `text` that fits, ending in no space.
fn longest_prefix(text: &str, fits: impl Fn(&str) -> bool) -> &str {
    let ends: Vec<usize> = text
        .char_indices()
        .map(|(at, c)| at + c.len_utf8())
        .collect();
    let (mut low, mut high) = (0usize, ends.len());
    let prefix = |count: usize| {
        count
            .checked_sub(1)
            .and_then(|last| ends.get(last))
            .map_or("", |end| text[..*end].trim_end())
    };
    while low < high {
        let middle = (low + high).div_ceil(2);
        if fits(prefix(middle)) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    prefix(low)
}

/// The topic for a record's facts as the workspace stores it; empty when there is nothing to say,
/// or the workspace keeps none.
pub(crate) fn topic(workspace: WorkspaceType, facts: &TopicFacts) -> String {
    let Some(max) = max_length(workspace) else {
        return String::new();
    };
    let mut parts = vec![one_line(&facts.severity), one_line(&facts.state)];
    if let Some((role, name)) = &facts.lead {
        let (role, name) = (one_line(role), one_line(name));
        if !role.is_empty() && !name.is_empty() {
            parts.push(format!("{role}: {name}"));
        }
    }
    let join = |parts: &[String]| {
        parts
            .iter()
            .filter(|part| !part.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(SEPARATOR)
    };
    let status = join(&parts);
    let title = one_line(&facts.title);
    let whole = join(&[status.clone(), title.clone()]);
    let fits = |line: &str| utf16_len(&escape(workspace, line)) <= max;
    if fits(&whole) {
        return escape(workspace, &whole);
    }
    if !title.is_empty() {
        let head = if status.is_empty() {
            String::new()
        } else {
            format!("{status}{SEPARATOR}")
        };
        let short = longest_prefix(&title, |start| fits(&format!("{head}{start}{ELLIPSIS}")));
        if !short.is_empty() {
            return escape(workspace, &format!("{head}{short}{ELLIPSIS}"));
        }
    }
    // Not even that: the line itself is cut. An ellipsis alone says nothing.
    let short = longest_prefix(&whole, |start| fits(&format!("{start}{ELLIPSIS}")));
    if short.is_empty() {
        return String::new();
    }
    escape(workspace, &format!("{short}{ELLIPSIS}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkspaceType as In;

    fn facts(title: &str) -> TopicFacts {
        TopicFacts {
            severity: "Critical".to_string(),
            state: "Acknowledged".to_string(),
            lead: Some(("Incident Commander".to_string(), "Ana Lee".to_string())),
            title: title.to_string(),
        }
    }

    #[test]
    fn a_topic_says_where_the_record_stands() {
        assert_eq!(
            topic(In::Slack, &facts("Checkout\n is  down")),
            "Critical · Acknowledged · Incident Commander: Ana Lee · Checkout is down"
        );
        assert_eq!(
            topic(
                In::Matrix,
                &TopicFacts {
                    state: "Scheduled".to_string(),
                    title: "Database upgrade".to_string(),
                    ..TopicFacts::default()
                }
            ),
            "Scheduled · Database upgrade"
        );
        assert_eq!(topic(In::Slack, &TopicFacts::default()), "");
        // Microsoft Teams' channels have none OneUptime can keep.
        assert_eq!(topic(In::MicrosoftTeams, &facts("x")), "");
    }

    #[test]
    fn a_long_title_is_shortened_and_the_status_is_not() {
        let long = facts(&"very ".repeat(200));
        let status = "Critical · Acknowledged · Incident Commander: Ana Lee · ";
        for (workspace, max) in [(In::Slack, 250), (In::Mattermost, 1024), (In::Matrix, 250)] {
            let topic = topic(workspace, &long);
            assert!(topic.starts_with(status), "{topic}");
            assert!(topic.ends_with('…'), "{topic}");
            assert!(utf16_len(&topic) <= max, "{workspace:?} {}", topic.len());
        }
        // What an escape adds counts.
        let topic = topic(In::Slack, &facts(&"&".repeat(300)));
        assert!(
            utf16_len(&topic) <= 250 && topic.ends_with("&amp;…"),
            "{topic}"
        );
    }

    #[test]
    fn typed_text_acts_as_nothing_in_a_topic() {
        let of = |title: &str| TopicFacts {
            title: title.to_string(),
            ..TopicFacts::default()
        };
        assert_eq!(
            topic(In::Slack, &of("<!channel> a & b")),
            "&lt;!channel&gt; a &amp; b"
        );
        assert_eq!(
            topic(In::Mattermost, &of("ping @channel now")),
            "ping @\u{2060}channel now"
        );
        assert_eq!(
            normalize(In::Slack, " &lt;a&gt;  &amp;lt; b "),
            "<a> &lt; b"
        );
    }
}
