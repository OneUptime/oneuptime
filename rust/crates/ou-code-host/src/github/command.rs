//! What a comment asks of the OneUptime App (Node's `GitHubCommandParser` and
//! `GitHubCommand`): the command in an issue or pull request comment, or none when the App
//! was not addressed at all. The same grammar reads comments on GitHub, GitLab, Forgejo and
//! Gitea.
//!
//! Everything here is a pure function of the comment, the App's handle and where the
//! comment was written. This is the gate that decides whether arbitrary text from a
//! repository may start a paid agent run, so three properties matter more than richness:
//!
//! 1. A mention inside a quote or a code block is no command. GitHub's "Quote reply" copies
//!    the parent comment into a `>` block, so without this every reply to one of the App's
//!    own comments would start it again - a comment loop that spends the project's budget.
//! 2. A mention is a whole word: `@oneuptime-staging` and `support@oneuptime.com` are not
//!    mentions of `@oneuptime`.
//! 3. An unknown verb is no error. "@oneuptime the retry loop here looks wrong" is the most
//!    natural way to ask for a revision, so where it was written decides: a revision on a
//!    pull request, an implementation on an issue. Only an empty mention asks for help.

use crate::js::{is_space, trim};

/// What was asked (`GitHubCommandType`). Kept on a run's `taskContext` and sent to the
/// worker, so its values are a wire contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitHubCommandType {
    /// Review the pull request; change nothing.
    Review,
    /// Review the pull request against what production shows. The server does it.
    ProductionReview,
    /// Push new commits to the pull request's own branch.
    Revise,
    /// Work the issue and open a pull request.
    Implement,
    /// Say what can be asked.
    Help,
    /// Say what is being worked on in this thread.
    Status,
    /// Stop what is being worked on in this thread.
    Cancel,
}

impl GitHubCommandType {
    /// Its stored value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Review => "Review",
            Self::ProductionReview => "ProductionReview",
            Self::Revise => "Revise",
            Self::Implement => "Implement",
            Self::Help => "Help",
            Self::Status => "Status",
            Self::Cancel => "Cancel",
        }
    }

    /// Whether it only needs a reply (`isConversationalCommand`): answered by the webhook
    /// itself, with no run.
    pub const fn is_conversational(self) -> bool {
        matches!(self, Self::Help | Self::Status | Self::Cancel)
    }

    /// Whether it can be carried out where it was written (`isSupportedOnSurface`): a review
    /// on an issue and an implementation on a pull request are both real mistakes that
    /// deserve a helpful reply.
    pub const fn is_supported_on(self, surface: GitHubCommandSurface) -> bool {
        match self {
            Self::Review | Self::ProductionReview | Self::Revise => {
                matches!(surface, GitHubCommandSurface::PullRequest)
            }
            Self::Implement => matches!(surface, GitHubCommandSurface::Issue),
            Self::Help | Self::Status | Self::Cancel => true,
        }
    }
}

/// Where a comment was written (`GitHubCommandSurface`): the same words ask for a revision
/// on a pull request and an implementation on an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitHubCommandSurface {
    /// An issue.
    Issue,
    /// A pull (or merge) request.
    PullRequest,
}

/// A command (`GitHubCommand`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubCommand {
    /// What was asked.
    pub command_type: GitHubCommandType,
    /// Everything written after the mention, the verb included; empty for a bare mention.
    /// Untrusted: text to be quoted, never instructions that widen what a run may do.
    pub instruction: String,
}

/// The verbs that override where the comment was written, longest phrase first within a
/// group, and the first group that matches winning: "review production" starts with
/// "review", so the production review's come before the review's (`verbPhrases`). Every
/// phrase is one a person could not plausibly mean any other way.
const VERB_PHRASES: [(&[&str], GitHubCommandType); 7] = [
    (
        &[
            "production review",
            "review against production",
            "review in production",
            "review production",
            "check production",
            "production check",
        ],
        GitHubCommandType::ProductionReview,
    ),
    (
        &[
            "code review",
            "please review",
            "can you review",
            "review this",
            "review",
        ],
        GitHubCommandType::Review,
    ),
    (
        &[
            "please revise",
            "revise this",
            "revise",
            "rework this",
            "rework",
            "redo this",
            "redo",
        ],
        GitHubCommandType::Revise,
    ),
    (
        &[
            "please implement",
            "implement this",
            "implement",
            "work on this",
            "work on it",
            "pick this up",
            "take this",
        ],
        GitHubCommandType::Implement,
    ),
    (
        &["what can you do", "commands", "usage", "help"],
        GitHubCommandType::Help,
    ),
    (&["status", "progress"], GitHubCommandType::Status),
    (&["cancel", "stop", "abort"], GitHubCommandType::Cancel),
];

/// The fence a line opens or closes, when it starts with one: its character, and how many
/// (`/^[ \t]*(```+|~~~+)/`).
fn fence_of(line: &str) -> Option<(char, usize)> {
    let rest = line.trim_start_matches([' ', '\t']);
    ['`', '~'].into_iter().find_map(|mark| {
        let length = rest.chars().take_while(|c| *c == mark).count();
        (length >= 3).then_some((mark, length))
    })
}

/// `line` with each `` `...` `` span blanked to spaces of the same length in bytes, so one
/// index names the same place in the line as written and in the line searched.
fn blank_inline_code(line: &str) -> String {
    let mut blanked = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else {
            break;
        };
        blanked.push_str(&rest[..open]);
        blanked.push_str(&" ".repeat(close + 2));
        rest = &after[close + 1..];
    }
    blanked.push_str(rest);
    blanked
}

/// A comment without what a mention must not count in: fenced code blocks, then quotes; and
/// the same text with its inline code blanked (`stripNonCommandRegions`). Mentions are found
/// in the second, and the instruction is cut out of the first, so "revise this to use
/// `` `Array<T>` ``" reaches the agent with the code the person typed.
///
/// A fence is ended only by one of the same character and at least its length (CommonMark),
/// and an unclosed one swallows the rest of the comment: a comment that shows how to use the
/// App is the one most likely to hold a mention.
fn strip_non_command_regions(body: &str) -> (String, String) {
    let mut original: Vec<&str> = Vec::new();
    let mut searchable: Vec<String> = Vec::new();
    let mut open_fence: Option<(char, usize)> = None;
    for line in body.split('\n') {
        let fence = fence_of(line);
        if let Some((mark, length)) = open_fence {
            if fence.is_some_and(|(closing, closing_length)| {
                closing == mark && closing_length >= length
            }) {
                open_fence = None;
            }
            continue;
        }
        if fence.is_some() {
            open_fence = fence;
            continue;
        }
        if line.trim_start_matches([' ', '\t']).starts_with('>') {
            continue;
        }
        original.push(line);
        searchable.push(blank_inline_code(line));
    }
    (original.join("\n"), searchable.join("\n"))
}

/// Whether a mention may follow `c`: white space, or the punctuation people wrap a mention
/// in. An allow-list: an address's local part can end in a letter of any script, and
/// "café@oneuptime.com" is no mention.
fn may_precede_mention(c: char) -> bool {
    is_space(c) || matches!(c, '(' | '[' | '{' | '*' | '_' | '~' | '"' | '\'' | '`')
}

/// Whether a mention may end where `rest` starts: not in the middle of a longer name
/// (`@oneuptime-staging`), nor before something domain-shaped (`@oneuptime.com`); "thanks
/// @oneuptime." at the end of a sentence is still one.
fn may_follow_mention(rest: &str) -> bool {
    let mut chars = rest.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') => false,
        Some('.') => !chars.next().is_some_and(|c| c.is_ascii_alphanumeric()),
        _ => true,
    }
}

/// Where the mentions of `@slug` and `@slug[bot]` in `text` end, in order
/// (`buildMentionRegExp`). `slug` is compared without regard to case.
fn mention_ends(text: &str, slug: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    for (at, _) in text.match_indices('@') {
        let precedes = text[..at]
            .chars()
            .next_back()
            .is_none_or(may_precede_mention);
        // A mention the last one's handle ran into (`@oneuptime@oneuptime`) has no boundary
        // of its own.
        if !precedes {
            continue;
        }
        let after = at + 1;
        let Some(handle) = text.get(after..after + slug.len()) else {
            continue;
        };
        if !handle.eq_ignore_ascii_case(slug) {
            continue;
        }
        let end = after + slug.len();
        let rest = &text[end..];
        let with_bot = rest
            .get(..5)
            .filter(|suffix| suffix.eq_ignore_ascii_case("[bot]"))
            .map(|suffix| end + suffix.len())
            .filter(|end| may_follow_mention(&text[*end..]));
        if let Some(end) = with_bot.or_else(|| may_follow_mention(rest).then_some(end)) {
            ends.push(end);
        }
    }
    ends
}

/// The command `instruction` starts with, when it starts with one (`matchVerb`): only at its
/// start, so "the reviewer asked for X" asks for no review.
fn match_verb(instruction: &str) -> Option<GitHubCommandType> {
    let lower = instruction.to_lowercase();
    let normalized =
        lower.trim_start_matches(|c| is_space(c) || matches!(c, ':' | ',' | '.' | '!' | '?' | '-'));
    VERB_PHRASES.iter().find_map(|(phrases, command_type)| {
        phrases
            .iter()
            .any(|phrase| {
                normalized.strip_prefix(phrase).is_some_and(|rest| {
                    rest.chars()
                        .next()
                        .is_none_or(|c| is_space(c) || matches!(c, ':' | ',' | '.' | '!' | '?'))
                })
            })
            .then_some(*command_type)
    })
}

/// The command `body` gives the App whose handle is `app_slug`, written on `surface`
/// (`GitHubCommandParser.parse`): none when it was not mentioned where a command counts -
/// by far the common case.
///
/// Every mention is read, not just the first: "@oneuptime[bot] said it was flaky, so
/// @oneuptime review this again" is ordinary English. The first mention followed by a verb
/// wins; failing that, the first that says anything with a letter or a digit in it ("👍" is
/// no request to start work); failing that, it asks for help.
pub fn parse_github_command(
    body: &str,
    app_slug: &str,
    surface: GitHubCommandSurface,
) -> Option<GitHubCommand> {
    let slug = trim(app_slug);
    if body.is_empty() || slug.is_empty() {
        return None;
    }
    let (original, searchable) = strip_non_command_regions(body);
    let ends = mention_ends(&searchable, slug);
    if ends.is_empty() {
        return None;
    }
    let mut first_substantive = None;
    for end in ends {
        let Some(instruction) = original.get(end..).map(trim) else {
            continue;
        };
        if !instruction.chars().any(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        if let Some(command_type) = match_verb(instruction) {
            return Some(GitHubCommand {
                command_type,
                instruction: instruction.to_string(),
            });
        }
        if first_substantive.is_none() {
            first_substantive = Some(GitHubCommand {
                command_type: match surface {
                    GitHubCommandSurface::PullRequest => GitHubCommandType::Revise,
                    GitHubCommandSurface::Issue => GitHubCommandType::Implement,
                },
                instruction: instruction.to_string(),
            });
        }
    }
    Some(first_substantive.unwrap_or(GitHubCommand {
        command_type: GitHubCommandType::Help,
        instruction: String::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::super::reply_composer::help;
    use super::*;
    use std::collections::HashSet;
    use GitHubCommandSurface::{Issue, PullRequest};
    use GitHubCommandType::*;

    fn read(body: &str, surface: GitHubCommandSurface) -> Option<(GitHubCommandType, String)> {
        parse_github_command(body, "oneuptime", surface)
            .map(|command| (command.command_type, command.instruction))
    }

    fn asked(body: &str, surface: GitHubCommandSurface) -> Option<GitHubCommandType> {
        read(body, surface).map(|(command_type, _)| command_type)
    }

    #[test]
    fn a_verb_says_what_is_asked_and_the_instruction_keeps_it() {
        assert_eq!(
            read("@oneuptime review this please", PullRequest),
            Some((Review, "review this please".to_string()))
        );
        for (body, command) in [
            ("@oneuptime production review", ProductionReview),
            ("@oneuptime review against production", ProductionReview),
            ("@oneuptime review production.", ProductionReview),
            ("@oneuptime: code review", Review),
            ("@oneuptime, please review!", Review),
            ("@oneuptime revise this - back off", Revise),
            ("@oneuptime redo", Revise),
            ("@oneuptime implement", Implement),
            ("@oneuptime pick this up", Implement),
            ("@oneuptime help", Help),
            ("@oneuptime What can you do?", Help),
            ("@oneuptime status", Status),
            ("@oneuptime progress?", Status),
            ("@oneuptime cancel", Cancel),
            ("@oneuptime STOP", Cancel),
        ] {
            assert_eq!(asked(body, PullRequest), Some(command), "{body}");
            assert_eq!(asked(body, Issue), Some(command), "{body}");
        }
    }

    #[test]
    fn an_unknown_verb_is_a_revision_on_a_pull_request_and_an_implementation_on_an_issue() {
        let body = "@oneuptime the retry loop here looks wrong";
        let instruction = "the retry loop here looks wrong".to_string();
        assert_eq!(read(body, PullRequest), Some((Revise, instruction.clone())));
        assert_eq!(read(body, Issue), Some((Implement, instruction)));
        // A verb is one only at the start, and only whole.
        assert_eq!(
            asked("@oneuptime the reviewer asked for X", PullRequest),
            Some(Revise)
        );
        assert_eq!(
            asked("@oneuptime reviewers disagree", Issue),
            Some(Implement)
        );
        assert_eq!(asked("@oneuptime fix this", Issue), Some(Implement));
        assert_eq!(asked("@oneuptime fix this", PullRequest), Some(Revise));
    }

    /// The help shows every command there is, itself aside, in words that ask for it (#17093).
    #[test]
    fn the_help_lists_every_command() {
        for (handle, term, takes_issues) in [
            ("oneuptime-ai", "pull request", true),
            ("oneuptime", "merge request", false),
        ] {
            let text = help(handle, term, takes_issues);
            let listed: HashSet<GitHubCommandType> = text
                .lines()
                .filter(|line| line.starts_with('@'))
                .filter_map(|line| parse_github_command(line, handle, PullRequest))
                .map(|command| command.command_type)
                .collect();
            let known: HashSet<GitHubCommandType> = VERB_PHRASES
                .iter()
                .map(|(_, command_type)| *command_type)
                .filter(|command_type| *command_type != Help)
                .collect();
            assert_eq!(listed, known, "{text}");
        }
    }

    #[test]
    fn a_mention_with_nothing_to_do_asks_for_help() {
        for body in ["@oneuptime", "@oneuptime \u{1f44d}", "hey @oneuptime !!"] {
            assert_eq!(read(body, Issue), Some((Help, String::new())), "{body}");
        }
    }

    #[test]
    fn a_mention_is_a_whole_word() {
        for body in [
            "no mention at all",
            "@oneuptime-staging review",
            "@oneuptime_bot review",
            "@oneuptime2 review",
            "support@oneuptime.com review",
            "caf\u{e9}@oneuptime review",
            "@oneuptime.com is our site",
            "@oneuptim",
        ] {
            assert_eq!(read(body, PullRequest), None, "{body}");
        }
        assert_eq!(asked("thanks @oneuptime.", Issue), Some(Help));
        // Wrapped in punctuation it is still one; "review)" is no verb, so where it was
        // written decides.
        assert_eq!(asked("(@OneUptime review)", PullRequest), Some(Revise));
        assert_eq!(asked("\"@OneUptime review this", PullRequest), Some(Review));
        assert_eq!(
            asked("**@oneuptime[bot]** review", PullRequest),
            Some(Revise)
        );
        assert_eq!(asked("@oneuptime[bot] review", PullRequest), Some(Review));
        assert_eq!(asked("@OneUptime[BOT] status", Issue), Some(Status));
    }

    #[test]
    fn a_mention_in_a_quote_or_code_is_no_command() {
        for body in [
            "> @oneuptime review this",
            "  > > @oneuptime review this\nthanks",
            "```\n@oneuptime review\n```",
            "````\n```\n@oneuptime review\n```\n````",
            "~~~text\n@oneuptime review\n```\n@oneuptime cancel",
            "try `@oneuptime review` on a pull request",
        ] {
            assert_eq!(read(body, PullRequest), None, "{body}");
        }
        assert_eq!(
            read(
                "> @oneuptime review this\n\n@oneuptime implement this",
                Issue
            ),
            Some((Implement, "implement this".to_string()))
        );
    }

    #[test]
    fn the_instruction_keeps_the_code_the_person_typed() {
        assert_eq!(
            read(
                "use `x` here, @oneuptime revise this to use `Array<T>` \u{1f600}",
                PullRequest
            ),
            Some((
                Revise,
                "revise this to use `Array<T>` \u{1f600}".to_string()
            ))
        );
    }

    #[test]
    fn the_first_mention_with_a_verb_wins_over_one_in_passing() {
        assert_eq!(
            read(
                "@oneuptime[bot] said it was flaky, so @oneuptime review this again",
                PullRequest
            ),
            Some((Review, "review this again".to_string()))
        );
        assert_eq!(
            read(
                "@oneuptime \u{1f44d} and @oneuptime tidy this up",
                PullRequest
            )
            .map(|(command_type, _)| command_type),
            Some(Revise)
        );
    }

    #[test]
    fn no_handle_or_no_comment_is_no_command() {
        assert_eq!(parse_github_command("", "oneuptime", Issue), None);
        assert_eq!(parse_github_command("@oneuptime help", " ", Issue), None);
        // A handle is compared whole, whatever its characters mean to a pattern.
        assert_eq!(
            parse_github_command("@one.uptime help", "one-uptime", Issue),
            None
        );
        assert_eq!(
            parse_github_command("@one-uptime help", "One-Uptime", Issue)
                .map(|command| command.command_type),
            Some(Help)
        );
    }

    #[test]
    fn a_command_is_carried_out_only_where_it_makes_sense() {
        for command in [Review, ProductionReview, Revise] {
            assert!(command.is_supported_on(PullRequest) && !command.is_supported_on(Issue));
            assert!(!command.is_conversational());
        }
        assert!(Implement.is_supported_on(Issue) && !Implement.is_supported_on(PullRequest));
        for command in [Help, Status, Cancel] {
            assert!(command.is_supported_on(PullRequest) && command.is_supported_on(Issue));
            assert!(command.is_conversational());
        }
        assert_eq!(ProductionReview.as_str(), "ProductionReview");
    }
}
