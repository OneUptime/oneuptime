//! What the entries of a record's feed say, word for word as Node's services wrote them: a state
//! changed, an owner added or removed, the records of an episode. Each is read in the Dashboard's
//! feed and, posted, in the record's Slack, Microsoft Teams, Mattermost and Matrix channels. A
//! note's entries are in [`crate::note_entries`].

use crate::feed::text_of;
use crate::owner_feeds::{OwnerKind, OWNER_TEAM_EMOJI, OWNER_USER_EMOJI};
use crate::record_entries::display_number;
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

/// Why a state changed, said beside its entry; none for no cause.
pub fn cause(root_cause: Option<&str>) -> Option<String> {
    let cause = root_cause
        .map(str::trim)
        .filter(|cause| !cause.is_empty())?;
    Some(format!("**Cause:**\n\n{cause}"))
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
        let private = format!("** (private {})", label.to_lowercase());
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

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
            Some("**Cause:**\n\nA bad deploy")
        );
        assert_eq!(cause(Some(" ")), None);
        assert_eq!(
            archiving(&link(), false),
            "**[Incident INC-7](https://ou.test/i)** is resolved. Archiving channel."
        );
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
