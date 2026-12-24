//! A grouping that failed, and what the feed of the record says of it (#18217): where a rule
//! matched an incident or an alert and no episode could be opened for it, the rule would look as if
//! it had worked, or had not matched (Node's `GroupingRuleEpisodeNotOpened`).

use crate::state::DomainError;
use ou_db_pg::StepFailure;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_wire::is_empty_error_phrase;
use thiserror::Error;

/// Why an episode was not opened, where the failure has no words for the people who read the feed.
const NOT_SAVED: &str = "OneUptime could not save the episode.";

/// Why a record was not grouped, or not to the end.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GroupingFailure {
    /// A rule matched the record and could not open an episode for it: the record is in none.
    #[error("{error}")]
    EpisodeNotOpened {
        /// The rule's name.
        rule_name: Option<String>,
        /// Why.
        error: DomainError,
    },
    /// Anything else.
    #[error(transparent)]
    Other(#[from] DomainError),
}

impl GroupingFailure {
    /// The rule called `rule_name` could not open an episode.
    pub(super) fn not_opened(rule_name: Option<&str>, error: DomainError) -> Self {
        Self::EpisodeNotOpened {
            rule_name: rule_name.map(str::to_string),
            error,
        }
    }

    /// What the feed of the record, an "incident" or an "alert" as `noun` says, tells of an episode
    /// that could not be opened: which rule matched, that the record is in no episode, what to do
    /// about it, and why. None for another failure.
    pub(crate) fn in_feed_of(&self, noun: &str) -> Option<String> {
        let Self::EpisodeNotOpened { rule_name, error } = self else {
            return None;
        };
        let name = rule_name.as_deref().map_or("", str::trim);
        let rule = if name.is_empty() {
            FeedMarkdown::template(&["A grouping rule"], &[])
        } else {
            FeedMarkdown::template(&["The **", "** grouping rule"], &[MarkdownArg::Text(name)])
        };
        let said = FeedMarkdown::template(
            &[
                "⚠️ ",
                " matched this ",
                " but could not open an episode for it, so the ",
                " is in no episode. You can add it to one from the ",
                "s list.\n\n",
                "",
            ],
            &[
                MarkdownArg::Markdown(&rule),
                MarkdownArg::Text(noun),
                MarkdownArg::Text(noun),
                MarkdownArg::Text(noun),
                MarkdownArg::Text(&why(error)),
            ],
        );
        Some(said.into_string())
    }
}

impl StepFailure for GroupingFailure {
    fn is_refusal(&self) -> bool {
        match self {
            Self::EpisodeNotOpened { error, .. } | Self::Other(error) => error.is_refusal(),
        }
    }
}

/// Why an episode was not opened, as the feed says it: in the words of a refusal, or in others that
/// were written for people. What a request is told while the database does not answer is to try
/// again, which OneUptime did.
fn why(error: &DomainError) -> String {
    let words = error.to_string();
    let is_for_people = error.is_refusal() || matches!(error, DomainError::Failed(_));
    if is_for_people && !is_empty_error_phrase(&words) {
        words.trim().to_string()
    } else {
        NOT_SAVED.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg::STORE_UNAVAILABLE_MESSAGE;

    fn refused(words: &str) -> DomainError {
        DomainError::BadData(words.to_string())
    }

    fn said(noun: &str, rule_name: Option<&str>, error: DomainError) -> String {
        let failure = GroupingFailure::not_opened(rule_name, error);
        failure.in_feed_of(noun).unwrap_or_default()
    }

    #[test]
    fn it_names_the_rule_and_says_what_to_do_and_why() {
        for noun in ["incident", "alert"] {
            let refusal = refused("The episode was refused.");
            assert_eq!(
                said(noun, Some(" Checkout "), refusal),
                format!(
                    "⚠️ The **Checkout** grouping rule matched this {noun} but could not open an episode for it, so the {noun} is in no episode. You can add it to one from the {noun}s list.\n\nThe episode was refused."
                )
            );
        }
        for no_name in [None, Some(""), Some("   ")] {
            assert_eq!(
                said("alert", no_name, refused("")),
                "⚠️ A grouping rule matched this alert but could not open an episode for it, so the alert is in no episode. You can add it to one from the alerts list.\n\nOneUptime could not save the episode."
            );
        }
    }

    #[test]
    fn it_says_why_only_in_words_written_for_people() {
        for (error, why) in [
            (
                refused("  This rule may not open episodes.  "),
                "This rule may not open episodes.",
            ),
            (
                DomainError::Failed("The rule's policies are gone.".to_string()),
                "The rule's policies are gone.",
            ),
            (refused("Server Error"), NOT_SAVED),
            (
                DomainError::Internal(r#"relation "AlertEpisode" is locked"#.to_string()),
                NOT_SAVED,
            ),
            (
                DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string()),
                NOT_SAVED,
            ),
        ] {
            let said = said("incident", Some("Checkout"), error);
            let reason = said.split_once("\n\n").map(|(_, reason)| reason);
            assert_eq!(reason, Some(why));
        }
    }

    #[test]
    fn neither_the_name_nor_the_reason_becomes_a_link_an_image_or_bold() {
        let said = said(
            "incident",
            Some("*Prod* ![x](https://example.com/x.png) [rule](https://example.com)"),
            refused("Read **this** [now](https://example.com)."),
        );
        for markdown in [
            " *Prod* ",
            "![x](https://example.com/x.png)",
            "[rule](https://example.com)",
            "**this**",
            "[now](https://example.com)",
        ] {
            assert!(!said.contains(markdown), "{said}");
        }
        assert!(said.contains("Prod") && said.contains("this"), "{said}");
    }

    #[test]
    fn a_step_that_failed_with_the_record_in_an_episode_says_nothing_of_one() {
        let failure = GroupingFailure::from(refused("The episode could not be raised."));
        assert_eq!(failure.in_feed_of("alert"), None);
        assert_eq!(failure.to_string(), "The episode could not be raised.");
    }
}
