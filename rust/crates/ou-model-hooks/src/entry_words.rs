//! What the entries of a record's feed say, word for word as Node's services wrote them: a state
//! changed, an owner added or removed, the records of an episode. Each is read in the Dashboard's
//! feed and, posted, in the record's Slack, Microsoft Teams, Mattermost and Matrix channels. A
//! note's entries are in [`crate::note_entries`].

use crate::created_entries::moment_text;
use crate::feed::text_of;
use crate::owner_feeds::{OwnerKind, OWNER_TEAM_EMOJI, OWNER_USER_EMOJI};
use crate::record_entries::display_number;
use crate::resource_rules::executed_line;
use chrono::{DateTime, Utc};
use ou_db_pg::PgRow;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::json;

/// The most records an entry names; it counts the rest (`MAX_MEMBERS_NAMED_IN_FEED`).
const MAX_MEMBERS_NAMED: usize = 20;

/// How far along a record is in a state, as the emoji of an entry says it
/// (`StateChangeFeedEmoji`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateStage {
    /// The state a record starts in.
    Created,
    /// Acknowledged, or a maintenance event under way.
    UnderWay {
        /// Whether the record is a maintenance event.
        is_maintenance: bool,
    },
    /// Resolved, or complete.
    Over,
    /// A maintenance event that has not started.
    NotStarted,
    /// Any other state.
    Other,
}

impl StateStage {
    /// The emoji an entry opens with.
    pub const fn emoji(self) -> &'static str {
        match self {
            Self::Created => "🔴",
            Self::UnderWay {
                is_maintenance: false,
            } => "👀",
            Self::UnderWay {
                is_maintenance: true,
            } => "⏳",
            Self::Over => "✅",
            Self::NotStarted => "🕒",
            Self::Other => "➡️",
        }
    }
}

/// `✅ Changed **[Incident INC-7](…) State** to **Resolved**`.
pub fn state_changed(stage: StateStage, record: &MarkdownText, state: &str) -> MarkdownText {
    FeedMarkdown::template(
        &["", " Changed **", " State** to **", "**"],
        &[
            MarkdownArg::Text(stage.emoji()),
            MarkdownArg::Markdown(record),
            MarkdownArg::Text(state),
        ],
    )
}

/// A state that was over before it was added to a history, with when it began and when it ended. What
/// it is the history of is in another state now, and is not said to be in this one: `📜 Added
/// **Acknowledged** to the history of **[Incident INC-7](…)**: it was in this state from Dec 26, 2026,
/// 10:05 AM UTC to Dec 26, 2026, 10:30 AM UTC.`
pub fn state_added_to_history(
    of: &MarkdownText,
    state: &str,
    [began, ended]: [DateTime<Utc>; 2],
) -> MarkdownText {
    FeedMarkdown::template(
        &[
            "📜 Added **",
            "** to the history of **",
            "**: it was in this state from ",
            " to ",
            ".",
        ],
        &[
            MarkdownArg::Text(state),
            MarkdownArg::Markdown(of),
            MarkdownArg::Text(&moment_text(began)),
            MarkdownArg::Text(&moment_text(ended)),
        ],
    )
}

/// The records an episode took along into its state, said after [`state_changed`]:
/// `. **2 incidents** in it moved to **Resolved** too.`; nothing for none.
pub fn members_moved(moved: usize, noun: &str, state: &str) -> MarkdownText {
    if moved == 0 {
        return FeedMarkdown::as_markdown("");
    }
    let counted = format!("{moved} {noun}{}", if moved == 1 { "" } else { "s" });
    FeedMarkdown::template(
        &[". **", "** in it moved to **", "** too."],
        &[MarkdownArg::Text(&counted), MarkdownArg::Text(state)],
    )
}

/// Why a state changed, said beside its entry; none for no cause. The cause stands right under its
/// label: there the Dashboard reads it, to say it in its reader's language
/// (`StateChangeFeedCause.ts`).
pub fn cause(root_cause: Option<&str>) -> Option<String> {
    let cause = root_cause
        .map(str::trim)
        .filter(|cause| !cause.is_empty())?;
    Some(format!("**Cause:**\n{cause}"))
}

/// What a record's channels are told last: `**[Incident INC-7](…)** is resolved. Archiving
/// channel.`
pub fn archiving(record: &MarkdownText, is_maintenance: bool) -> String {
    let over = if is_maintenance {
        "** is complete. Archiving channel."
    } else {
        "** is resolved. Archiving channel."
    };
    FeedMarkdown::template(&["**", over], &[MarkdownArg::Markdown(record)]).into_string()
}

/// An owner added to a record, or removed from it: `👨🏻‍💻 Added **Ana** to the
/// [Incident INC-7](…) as the owner.`
pub fn owner_changed(
    kind: OwnerKind,
    is_removed: bool,
    owner: MarkdownArg<'_>,
    record: &MarkdownText,
) -> String {
    let (verb, preposition) = if is_removed {
        ("Removed", "from")
    } else {
        ("Added", "to")
    };
    let opening = match kind {
        OwnerKind::User => format!("{OWNER_USER_EMOJI} {verb} **"),
        OwnerKind::Team => format!("{OWNER_TEAM_EMOJI} {verb} team **"),
    };
    let between = format!("** {preposition} the ");
    FeedMarkdown::template(
        &[&opening, &between, " as the owner."],
        &[owner, MarkdownArg::Markdown(record)],
    )
    .into_string()
}

/// A record as another one's entry names it (`describeFeedMention`): by its number and its title,
/// or as private with no title, since who reads the entry may not be allowed to read the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    /// `**Incident INC-7**`, or `**Incident INC-7** (private incident)`.
    pub subject: MarkdownText,
    /// `: Checkout is down`; empty for a private record.
    pub title_suffix: MarkdownText,
}

/// The record `row` as another one's entry names it, `label` being its kind ("Incident").
pub fn mention(label: &str, number_column: &str, row: &PgRow) -> Mention {
    let number = match display_number(row, number_column) {
        number if number.is_empty() => "#N/A".to_string(),
        number => number,
    };
    let named = format!("{label} {number}");
    if row.get("isPrivate") == Some(&json!(true)) {
        let private = format!("** {}", crate::told_to_others::private_note(label));
        return Mention {
            subject: FeedMarkdown::template(&["**", &private], &[MarkdownArg::Text(&named)]),
            title_suffix: FeedMarkdown::as_markdown(""),
        };
    }
    let title = text_of(row, "title")
        .filter(|title| !title.is_empty())
        .unwrap_or("No title");
    Mention {
        subject: FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&named)]),
        title_suffix: FeedMarkdown::template(&[": ", ""], &[MarkdownArg::Text(title)]),
    }
}

/// The records added to an episode at once (`EpisodeMembersBatch.getAddedFeedMarkdown`): one by
/// name, several as a list of at most 20 and how many more. None for none.
pub fn members_added(mentions: &[Mention], noun: &str) -> Option<String> {
    let said = match mentions {
        [] => return None,
        [one] => FeedMarkdown::template(
            &["", " added to episode", ""],
            &[
                MarkdownArg::Markdown(&one.subject),
                MarkdownArg::Markdown(&one.title_suffix),
            ],
        ),
        many => {
            let mut lines: Vec<MarkdownText> = many
                .iter()
                .take(MAX_MEMBERS_NAMED)
                .map(|mention| {
                    FeedMarkdown::template(
                        &["", "", ""],
                        &[
                            MarkdownArg::Markdown(&mention.subject),
                            MarkdownArg::Markdown(&mention.title_suffix),
                        ],
                    )
                })
                .collect();
            let more = many.len().saturating_sub(MAX_MEMBERS_NAMED);
            if more > 0 {
                let more = format!("and {more} more {noun}{}", if more == 1 { "" } else { "s" });
                lines.push(FeedMarkdown::template(
                    &["", ""],
                    &[MarkdownArg::Text(&more)],
                ));
            }
            let items: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
            let list = FeedMarkdown::bullet_list(&items, None);
            let counted = format!("{} {noun}s", many.len());
            FeedMarkdown::template(
                &["**", "** added to episode:\n\n", ""],
                &[MarkdownArg::Text(&counted), MarkdownArg::Markdown(&list)],
            )
        }
    };
    Some(said.into_string())
}

/// A record taken out of an episode: `**Incident INC-7** removed from episode: Checkout is down`.
pub fn member_removed(mention: &Mention) -> String {
    FeedMarkdown::template(
        &["", " removed from episode", ""],
        &[
            MarkdownArg::Markdown(&mention.subject),
            MarkdownArg::Markdown(&mention.title_suffix),
        ],
    )
    .into_string()
}

/// What a record's own feed says of the episode it was added to, or removed from: `Added to
/// **Episode #3**: Checkout`.
pub fn episode_of_member(is_removed: bool, episode: &Mention) -> String {
    FeedMarkdown::template(
        &[
            if is_removed {
                "Removed from "
            } else {
                "Added to "
            },
            "",
            "",
        ],
        &[
            MarkdownArg::Markdown(&episode.subject),
            MarkdownArg::Markdown(&episode.title_suffix),
        ],
    )
    .into_string()
}

/// How the feeds name an alert incident rule: "Alert Incident Rule executed"
/// (`ALERT_INCIDENT_RULE_KIND`).
pub const ALERT_INCIDENT_RULE_KIND: &str = "Alert Incident Rule";

/// A record as the entries of a link to it name it (`describeLinkedRecord`): `**[Alert #3](…)**`
/// and `: Disk full`, or `**[Alert #3](…)** (private alert)` and no title for a private one. Its
/// number and link are kept, so the entry still says what happened, but its title is never
/// written where people who cannot see it read: the other record's feed and its channels. Its
/// title is placed as text, so it reads as typed and becomes no link, image or mention. `label`
/// is its kind and number ("Alert #3", or "Alert" with none); `private_noun` names its kind when
/// it is private ("alert").
pub fn linked_mention(
    label: &str,
    link: &str,
    title: Option<&str>,
    private_noun: Option<&str>,
) -> Mention {
    let subject = FeedMarkdown::template(
        &["**[", "](", ")**"],
        &[MarkdownArg::Text(label), MarkdownArg::Text(link)],
    );
    if let Some(noun) = private_noun {
        let private = format!(" {}", crate::told_to_others::private_note(noun));
        return Mention {
            subject: FeedMarkdown::template(&["", &private], &[MarkdownArg::Markdown(&subject)]),
            title_suffix: FeedMarkdown::as_markdown(""),
        };
    }
    let title = title
        .filter(|title| !title.is_empty())
        .unwrap_or("No title");
    Mention {
        subject,
        title_suffix: FeedMarkdown::template(&[": ", ""], &[MarkdownArg::Text(title)]),
    }
}

/// A record's kind and number as a link names it (`withNumber`): "Incident INC-7", or the kind
/// alone for a record with no number.
pub fn with_number(label: &str, number: &str) -> String {
    if number.is_empty() {
        label.to_string()
    } else {
        format!("{label} {number}")
    }
}

/// The incident's entry of an alert linked to it, or unlinked from it: `🔗 Linked **[Alert #3](…)**
/// to **[Incident #7](…)**: Disk full`, `Unlinked **[Alert #3](…)** from **[Incident #7](…)**: …`.
pub fn alert_link_changed(is_linked: bool, alert: &Mention, incident: &MarkdownText) -> String {
    let literals: [&str; 4] = if is_linked {
        ["🔗 Linked ", " to ", "", ""]
    } else {
        ["Unlinked ", " from ", "", ""]
    };
    FeedMarkdown::template(
        &literals,
        &[
            MarkdownArg::Markdown(&alert.subject),
            MarkdownArg::Markdown(incident),
            MarkdownArg::Markdown(&alert.title_suffix),
        ],
    )
    .into_string()
}

/// The alert's entry of the incident it was linked to, or unlinked from: `🔗 Linked to
/// **[Incident #7](…)**: Checkout is down`, `Unlinked from **[Incident #7](…)**: …`.
pub fn incident_link_changed(is_linked: bool, incident: &Mention) -> String {
    FeedMarkdown::template(
        &[
            if is_linked {
                "🔗 Linked to "
            } else {
                "Unlinked from "
            },
            "",
            "",
        ],
        &[
            MarkdownArg::Markdown(&incident.subject),
            MarkdownArg::Markdown(&incident.title_suffix),
        ],
    )
    .into_string()
}

/// The one entry of an incident declared from alerts (`getDeclaredFromAlertsMarkdown`): the
/// alerts in the order given, private ones without their titles, headed with the alert incident
/// rule that declared it when one did - `🚨 **Alert Incident Rule executed:** **Disk**` - so
/// the incident, its channels and everyone reading them see why it exists.
pub fn declared_from_alerts(alerts: &[Mention], declared_by_rule: Option<&str>) -> String {
    let lines: Vec<MarkdownText> = alerts
        .iter()
        .map(|alert| {
            FeedMarkdown::template(
                &["", "", ""],
                &[
                    MarkdownArg::Markdown(&alert.subject),
                    MarkdownArg::Markdown(&alert.title_suffix),
                ],
            )
        })
        .collect();
    let items: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let list = FeedMarkdown::bullet_list(&items, None);
    let counted = format!(
        "🔗 Declared from {} {}:\n\n",
        alerts.len(),
        if alerts.len() == 1 { "alert" } else { "alerts" }
    );
    let declared_from = FeedMarkdown::template(&[&counted, ""], &[MarkdownArg::Markdown(&list)]);
    let Some(rule) = declared_by_rule
        .map(str::trim)
        .filter(|rule| !rule.is_empty())
    else {
        return declared_from.into_string();
    };
    let executed = format!("🚨 **{ALERT_INCIDENT_RULE_KIND} executed:** **");
    FeedMarkdown::template(
        &[&executed, "**\n\n", ""],
        &[
            MarkdownArg::Text(rule),
            MarkdownArg::Markdown(&declared_from),
        ],
    )
    .into_string()
}

/// The alert's entry of the alert incident rule that ran on it (`createRuleExecutedFeedItem`,
/// `createRuleLinkedFeedItem`): `🚨 **Alert Incident Rule executed:** **Disk**` and the incident
/// it declared, or `🔗` and the open incident the alert joined instead. `incident` is only named
/// ("Incident INC-7") and linked, as who reads the alert may not be allowed to read the incident.
/// `waited` is how long the alert had stayed unresolved, for a rule that waits.
pub fn alert_incident_rule_executed(
    rule: &str,
    (incident, link): (&str, &str),
    is_declared: bool,
    waited: Option<&str>,
) -> String {
    let rule = if rule.is_empty() {
        "Unnamed Rule"
    } else {
        rule
    };
    let (emoji, opening, closing) = if is_declared {
        ("🚨", "\n\nDeclared **[", ")** from this alert")
    } else {
        (
            "🔗",
            "\n\nLinked this alert to open **[",
            ")** instead of declaring a new incident",
        )
    };
    let line = executed_line(emoji, ALERT_INCIDENT_RULE_KIND, &[rule.to_string()]);
    let closing = match waited {
        Some(waited) => format!("{closing}: it had stayed unresolved for {waited}."),
        None => format!("{closing}."),
    };
    FeedMarkdown::template(
        &["", opening, "](", &closing],
        &[
            MarkdownArg::Markdown(&line),
            MarkdownArg::Text(incident),
            MarkdownArg::Text(link),
        ],
    )
    .into_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn an_alert_is_told_which_rule_declared_or_found_its_incident() {
        let incident = ("Incident INC-7", "https://ou.test/i");
        assert_eq!(
            alert_incident_rule_executed("Disk *full*", incident, true, None),
            "🚨 **Alert Incident Rule executed:** **Disk \\*full\\***\n\nDeclared **[Incident INC-7](https://ou.test/i)** from this alert."
        );
        assert_eq!(
            alert_incident_rule_executed("", incident, false, Some("1 minute")),
            "🔗 **Alert Incident Rule executed:** **Unnamed Rule**\n\nLinked this alert to open **[Incident INC-7](https://ou.test/i)** instead of declaring a new incident: it had stayed unresolved for 1 minute."
        );
    }

    #[test]
    fn a_linked_record_is_named_by_its_link_and_title_unless_it_is_private() {
        let alert = linked_mention("Alert #3", "https://ou.test/a", Some("Disk *full*"), None);
        assert_eq!(alert.subject.as_str(), "**[Alert #3](https://ou.test/a)**");
        assert_eq!(alert.title_suffix.as_str(), r": Disk \*full\*");
        let untitled = linked_mention("Alert", "https://ou.test/a", Some(""), None);
        assert_eq!(untitled.subject.as_str(), "**[Alert](https://ou.test/a)**");
        assert_eq!(untitled.title_suffix.as_str(), ": No title");
        let private = linked_mention(
            "Alert #3",
            "https://ou.test/a",
            Some("Payroll"),
            Some("alert"),
        );
        assert_eq!(
            private.subject.as_str(),
            "**[Alert #3](https://ou.test/a)** (private alert)"
        );
        assert_eq!(private.title_suffix.as_str(), "");
        assert_eq!(with_number("Incident", "INC-7"), "Incident INC-7");
        assert_eq!(with_number("Incident", ""), "Incident");
    }

    #[test]
    fn a_link_is_told_on_the_incident_and_on_the_alert() {
        let alert = linked_mention("Alert #3", "https://ou.test/a", Some("Disk full"), None);
        let incident = linked_mention("Incident #7", "https://ou.test/i", Some("Checkout"), None);
        assert_eq!(
            alert_link_changed(true, &alert, &incident.subject),
            "🔗 Linked **[Alert #3](https://ou.test/a)** to **[Incident #7](https://ou.test/i)**: Disk full"
        );
        assert_eq!(
            alert_link_changed(false, &alert, &incident.subject),
            "Unlinked **[Alert #3](https://ou.test/a)** from **[Incident #7](https://ou.test/i)**: Disk full"
        );
        assert_eq!(
            incident_link_changed(true, &incident),
            "🔗 Linked to **[Incident #7](https://ou.test/i)**: Checkout"
        );
        assert_eq!(
            incident_link_changed(false, &incident),
            "Unlinked from **[Incident #7](https://ou.test/i)**: Checkout"
        );
    }

    #[test]
    fn an_incident_declared_from_alerts_lists_them_once() {
        let disk = linked_mention("Alert #3", "https://ou.test/3", Some("Disk full"), None);
        let payroll = linked_mention("Alert #4", "https://ou.test/4", None, Some("alert"));
        assert_eq!(
            declared_from_alerts(std::slice::from_ref(&disk), None),
            "🔗 Declared from 1 alert:\n\n- **[Alert #3](https://ou.test/3)**: Disk full"
        );
        assert_eq!(
            declared_from_alerts(&[disk, payroll], Some(" Disk rule ")),
            "🚨 **Alert Incident Rule executed:** **Disk rule**\n\n🔗 Declared from 2 alerts:\n\n- **[Alert #3](https://ou.test/3)**: Disk full\n- **[Alert #4](https://ou.test/4)** (private alert)"
        );
    }

    fn link() -> MarkdownText {
        FeedMarkdown::as_markdown("[Incident INC-7](https://ou.test/i)")
    }

    fn row(row: Value) -> PgRow {
        row.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_state_change_says_where_the_record_is_now() {
        assert_eq!(
            state_changed(StateStage::Over, &link(), "Resolved").as_str(),
            "✅ Changed **[Incident INC-7](https://ou.test/i) State** to **Resolved**"
        );
        let maintenance = StateStage::UnderWay {
            is_maintenance: true,
        };
        assert_eq!(maintenance.emoji(), "⏳");
        assert_eq!(
            members_moved(2, "incident", "Resolved").as_str(),
            ". **2 incidents** in it moved to **Resolved** too."
        );
        assert_eq!(
            members_moved(1, "alert", "Resolved").as_str(),
            ". **1 alert** in it moved to **Resolved** too."
        );
        assert!(members_moved(0, "alert", "Resolved").is_empty());
        assert_eq!(
            cause(Some(" A bad deploy ")).as_deref(),
            Some("**Cause:**\nA bad deploy")
        );
        assert_eq!(cause(Some(" ")), None);
        assert_eq!(
            archiving(&link(), false),
            "**[Incident INC-7](https://ou.test/i)** is resolved. Archiving channel."
        );
    }

    #[test]
    fn a_state_added_to_a_history_says_from_when_to_when_it_held() {
        let began = DateTime::UNIX_EPOCH + chrono::Duration::seconds(1_798_279_500);
        let held = [began, began + chrono::Duration::minutes(25)];
        assert_eq!(
            state_added_to_history(&link(), "Acknowledged", held).as_str(),
            "📜 Added **Acknowledged** to the history of **[Incident INC-7](https://ou.test/i)**: it was in this state from Dec 26, 2026, 10:05 AM UTC to Dec 26, 2026, 10:30 AM UTC."
        );
        let named_like_a_link = "[Pay](https://pay.example.com)";
        let said = state_added_to_history(&link(), named_like_a_link, held);
        assert!(!said.as_str().contains(named_like_a_link), "{said:?}");
    }

    #[test]
    fn an_owner_is_added_to_the_record_and_removed_from_it() {
        assert_eq!(
            owner_changed(OwnerKind::User, false, MarkdownArg::Text("Ana"), &link()),
            format!(
                "{OWNER_USER_EMOJI} Added **Ana** to the [Incident INC-7](https://ou.test/i) as the owner."
            )
        );
        assert_eq!(
            owner_changed(OwnerKind::Team, true, MarkdownArg::Text("SRE"), &link()),
            format!(
                "{OWNER_TEAM_EMOJI} Removed team **SRE** from the [Incident INC-7](https://ou.test/i) as the owner."
            )
        );
    }

    #[test]
    fn an_episode_names_the_records_added_to_it() {
        let named = |number: i32, is_private: bool| {
            mention(
                "Incident",
                "incidentNumber",
                &row(json!({
                    "incidentNumber": number, "title": "Checkout", "isPrivate": is_private,
                })),
            )
        };
        assert_eq!(
            members_added(&[named(7, false)], "incident").as_deref(),
            Some("**Incident #7** added to episode: Checkout")
        );
        // Who may not read a private incident does not read its title here.
        assert_eq!(
            members_added(&[named(7, true)], "incident").as_deref(),
            Some("**Incident #7** (private incident) added to episode")
        );
        let many: Vec<Mention> = (1..=22).map(|number| named(number, false)).collect();
        let said = members_added(&many, "incident").unwrap_or_default();
        assert!(
            said.starts_with("**22 incidents** added to episode:\n\n- **Incident #1**: Checkout\n"),
            "{said}"
        );
        assert!(
            said.trim_end().ends_with("- and 2 more incidents"),
            "{said}"
        );
        assert_eq!(members_added(&[], "incident"), None);
        assert_eq!(
            member_removed(&named(7, false)),
            "**Incident #7** removed from episode: Checkout"
        );
        assert_eq!(
            episode_of_member(true, &named(7, false)),
            "Removed from **Incident #7**: Checkout"
        );
    }
}
